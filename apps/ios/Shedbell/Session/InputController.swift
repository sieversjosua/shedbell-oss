import AVFoundation
import UIKit

/// Turns touches on the session canvas into mouse input and owns the local zoom.
///
/// - Tap: left click under the finger, like on any page. Two quick taps: double click (the shed
///   counts clicks).
/// - One-finger move: shows the cursor and moves it relatively, like a laptop trackpad (with
///   acceleration), for targets smaller than a finger. While it shows, taps click at the cursor,
///   wherever the finger is; it fades after the click, or when left alone.
/// - Two-finger tap: right click.
/// - Press and hold, then move: drag with the left button down (select text, move windows).
/// - Two-finger pan: scroll the shed, always (also when zoomed).
/// - Pinch: local zoom only; the zoomed view follows the cursor.
///
/// Coordinates are normalized to the video frame (docs/protocol.md).
@MainActor
final class InputController: NSObject, UIGestureRecognizerDelegate, DisplayLinkTarget {
    var send: @MainActor (InputEvent) -> Void = { _ in }
    var onZoomChange: @MainActor (Bool) -> Void = { _ in }

    private weak var canvas: UIView?
    private weak var video: VideoLayerView?

    private let tap = UITapGestureRecognizer()
    private let twoFingerTap = UITapGestureRecognizer()
    private let move = UIPanGestureRecognizer()
    private let hold = UILongPressGestureRecognizer()
    private let twoFingerPan = UIPanGestureRecognizer()
    private let pinch = UIPinchGestureRecognizer()
    private let lightHaptic = UIImpactFeedbackGenerator(style: .light)
    private let holdHaptic = UIImpactFeedbackGenerator(style: .medium)

    private var flushLink: CADisplayLink?

    // Cursor, normalized to the video frame.
    private var cursor = CGPoint(x: 0.5, y: 0.5)
    private var cursorDirty = false
    /// The cursor shows, and taps click at it.
    private var aiming = false {
        didSet { if aiming != oldValue { video?.showCursor(aiming) } }
    }
    private var aimingEnds: Task<Void, Never>?
    private static let aimFor: Duration = .seconds(8)
    private var lastClick = -Double.infinity
    private static let doubleTapWithin = 0.35
    /// Where the finger of the next tap landed, once the shed's pointer was sent there.
    private var landed: CGPoint?
    private var lastMoveLocation = CGPoint.zero
    private var lastHoldLocation = CGPoint.zero
    private var buttonDown = false

    // Two-finger gestures
    private enum TwoFingerMode { case idle, undecided, zoom, scroll }
    private var mode = TwoFingerMode.idle
    private var startZoom: CGFloat = 1
    private var startOffset = CGPoint.zero
    private var startCentroid = CGPoint.zero
    private var lastCentroid = CGPoint.zero
    private var pendingScroll: (dx: Double, dy: Double)?
    /// Coasting after a two-finger flick, in screen points per second (finger direction). macOS
    /// generates momentum in the trackpad driver, below injected events, so the phone does it.
    private var momentum: CGPoint?
    private var momentumStarted = false
    private let momentumMinSpeed: CGFloat = 150
    private let momentumStopStep: CGFloat = 0.3
    /// Velocity kept per 1/60 s (iOS-like deceleration).
    private let momentumDecay: CGFloat = 0.96

    // Local view transform: screen = center + offset + zoom * (p - center), p in `content`'s place.
    private var zoom: CGFloat = 1
    private var offset = CGPoint.zero
    private var reportedZoomed = false
    /// The canvas without the keyboard over it.
    var fullSize = CGSize.zero
    /// Pinched by the human; otherwise the view keeps to `fitZoom`.
    private var pinched = false
    /// The focused field, as fractions of the frame: stays in view while the keyboard is up.
    var fieldPlace: CGPoint? {
        didSet {
            guard fieldPlace != oldValue, !pinched, mode == .idle, fitZoom > 1.001 else { return }
            resetZoom(animated: true)
        }
    }

    /// A field has focus. Without one (a terminal, say) there is no telling where the typed text
    /// appears, so the whole window stays visible above the keyboard.
    var hasField = false {
        didSet { if hasField != oldValue, !pinched, mode == .idle { resetZoom(animated: true) } }
    }

    /// The zoom at rest: 1, or with the keyboard up what keeps the window as large as without it.
    /// Only part of it shows then, with the field being filled.
    private var fitZoom: CGFloat {
        guard hasField, hasVideo, fullSize.width > 0, content.width > 0 else { return 1 }
        return min(max(fitted(in: fullSize).width / content.width, 1), maxZoom)
    }

    /// Where the window sits on the canvas at zoom 1: all of it, above the keyboard.
    private var content: CGRect { fitted(in: canvas?.bounds.size ?? .zero) }

    private func fitted(in size: CGSize) -> CGRect {
        let room = CGRect(origin: .zero, size: size)
        guard let video, hasVideo else { return room }
        return AVMakeRect(aspectRatio: video.videoSize, insideRect: room)
    }

    private let maxZoom: CGFloat = 6
    /// Scale change that marks a two-finger gesture as a pinch rather than a scroll.
    private let pinchThreshold: CGFloat = 0.12
    private let scrollThreshold: CGFloat = 8
    /// Cursor gain: 1:1 with the finger when slow, faster when flicked.
    private let baseGain: CGFloat = 1.0
    private let maxExtraGain: CGFloat = 1.8
    private let accelerationVelocity: CGFloat = 1_200
    /// Keep the cursor this far inside the screen edges when zoomed.
    private let followMargin: CGFloat = 48

    init(canvas: UIView, video: VideoLayerView) {
        self.canvas = canvas
        self.video = video
        super.init()

        tap.numberOfTouchesRequired = 1
        tap.addTarget(self, action: #selector(handleTap(_:)))
        twoFingerTap.numberOfTouchesRequired = 2
        twoFingerTap.addTarget(self, action: #selector(handleTwoFingerTap(_:)))

        move.minimumNumberOfTouches = 1
        move.maximumNumberOfTouches = 1
        move.addTarget(self, action: #selector(handleMove(_:)))

        hold.minimumPressDuration = 0.3
        hold.allowableMovement = 10
        hold.addTarget(self, action: #selector(handleHold(_:)))

        twoFingerPan.minimumNumberOfTouches = 2
        twoFingerPan.maximumNumberOfTouches = 2
        twoFingerPan.addTarget(self, action: #selector(handleTwoFinger(_:)))
        pinch.addTarget(self, action: #selector(handleTwoFinger(_:)))

        for recognizer in [tap, twoFingerTap, move, hold, twoFingerPan, pinch] {
            recognizer.delegate = self
            canvas.addGestureRecognizer(recognizer)
        }
        lightHaptic.prepare()
        video.cursor = cursor
    }

    func stop() {
        flushLink?.invalidate()
        flushLink = nil
        if buttonDown {
            send(.pointer(.up, cursor))
            buttonDown = false
        }
    }

    // MARK: - Clicks

    @objc private func handleTap(_ recognizer: UITapGestureRecognizer) {
        guard recognizer.state == .ended, hasVideo else { return }
        // Where it landed, not where it lifted: the pointer is there already.
        if let landed, !aiming, CACurrentMediaTime() - lastClick > Self.doubleTapWithin {
            setCursor(landed)
            click(.left)
        } else {
            click(.left, at: recognizer.location(in: canvas))
        }
        landed = nil
    }

    @objc private func handleTwoFingerTap(_ recognizer: UITapGestureRecognizer) {
        guard recognizer.state == .ended, hasVideo else { return }
        click(.right, at: recognizer.location(in: canvas))
    }

    private func click(_ button: InputEvent.Button, at location: CGPoint) {
        // The second tap of a double click never lands exactly on the first; the shed needs it to.
        if CACurrentMediaTime() - lastClick > Self.doubleTapWithin { pointUnderFinger(location) }
        click(button)
    }

    private func click(_ button: InputEvent.Button) {
        lastClick = CACurrentMediaTime()
        flushPending()
        lightHaptic.impactOccurred()
        if !aiming { video?.showTap() }
        send(.pointer(.down, cursor, button))
        send(.pointer(.up, cursor, button))
        lightHaptic.prepare()
        endAiming(after: .milliseconds(600))
    }

    /// Puts the cursor where the finger is, unless the human is aiming with it.
    private func pointUnderFinger(_ location: CGPoint) {
        guard !aiming, let place = place(under: location) else { return }
        setCursor(place)
    }

    private func setCursor(_ place: CGPoint) {
        cursor = place
        video?.cursor = place
        cursorDirty = true
    }

    /// A place on the canvas as fractions of the frame; nil beside the video.
    private func place(under location: CGPoint) -> CGPoint? {
        guard let canvas, hasVideo else { return nil }
        let content = content
        guard content.width > 0, content.height > 0 else { return nil }
        let center = CGPoint(x: canvas.bounds.midX, y: canvas.bounds.midY)
        let point = CGPoint(x: center.x + (location.x - center.x - offset.x) / zoom,
                            y: center.y + (location.y - center.y - offset.y) / zoom)
        guard content.contains(point) else { return nil }
        return CGPoint(x: (point.x - content.minX) / content.width, y: (point.y - content.minY) / content.height)
    }

    private func endAiming(after delay: Duration) {
        aimingEnds?.cancel()
        aimingEnds = Task { [weak self] in
            try? await Task.sleep(for: delay)
            guard !Task.isCancelled, let self else { return }
            if self.isActive(self.move) || self.isActive(self.hold) { return self.endAiming(after: Self.aimFor) }
            self.aiming = false
        }
    }

    // MARK: - Cursor movement

    @objc private func handleMove(_ recognizer: UIPanGestureRecognizer) {
        guard let canvas else { return }
        let location = recognizer.location(in: canvas)
        switch recognizer.state {
        case .began:
            lastMoveLocation = location
            aiming = true
            endAiming(after: Self.aimFor)
        case .changed:
            let velocity = recognizer.velocity(in: canvas)
            moveCursor(by: CGPoint(x: location.x - lastMoveLocation.x, y: location.y - lastMoveLocation.y),
                       speed: hypot(velocity.x, velocity.y))
            lastMoveLocation = location
        default:
            flushPending()
            endAiming(after: Self.aimFor)
        }
    }

    /// Press and hold starts a drag; moving while held drags with the button down.
    @objc private func handleHold(_ recognizer: UILongPressGestureRecognizer) {
        guard let canvas, hasVideo else { return }
        let location = recognizer.location(in: canvas)
        switch recognizer.state {
        case .began:
            pointUnderFinger(location)
            aiming = true
            endAiming(after: Self.aimFor)
            flushPending()
            holdHaptic.impactOccurred()
            buttonDown = true
            send(.pointer(.down, cursor))
            lastHoldLocation = location
        case .changed:
            // Drags are deliberate; no acceleration.
            moveCursor(by: CGPoint(x: location.x - lastHoldLocation.x, y: location.y - lastHoldLocation.y), speed: 0)
            lastHoldLocation = location
        case .ended, .cancelled, .failed:
            guard buttonDown else { return }
            flushPending()
            send(.pointer(.up, cursor))
            buttonDown = false
        default:
            break
        }
    }

    private func moveCursor(by delta: CGPoint, speed: CGFloat) {
        guard let video, hasVideo else { return }
        let content = content
        guard content.width > 0, content.height > 0 else { return }
        let gain = baseGain + maxExtraGain * min(speed / accelerationVelocity, 1)
        // On-screen size of the frame is content × zoom, so the cursor tracks the finger 1:1 at base gain.
        cursor.x = min(max(cursor.x + delta.x * gain / (content.width * zoom), 0), 1)
        cursor.y = min(max(cursor.y + delta.y * gain / (content.height * zoom), 0), 1)
        video.cursor = cursor
        cursorDirty = true
        followCursor()
        startFlushing()
    }

    private var hasVideo: Bool { (video?.videoSize ?? .zero) != .zero }

    // MARK: - Two fingers (pinch zoom / scroll)

    @objc private func handleTwoFinger(_ recognizer: UIGestureRecognizer) {
        guard let canvas else { return }
        switch recognizer.state {
        case .began, .changed:
            // Lifting one finger moves the centroid abruptly; ignore until it is two again.
            guard recognizer.numberOfTouches == 2 else { return }
            updateTwoFinger(centroid: recognizer.location(in: canvas))
        case .ended, .cancelled, .failed:
            if !isActive(pinch), !isActive(twoFingerPan) { endTwoFinger() }
        default:
            break
        }
    }

    private func isActive(_ recognizer: UIGestureRecognizer) -> Bool {
        recognizer.state == .began || recognizer.state == .changed
    }

    private func updateTwoFinger(centroid: CGPoint) {
        if mode == .idle {
            mode = .undecided
            startZoom = zoom
            startOffset = offset
            startCentroid = centroid
            lastCentroid = centroid
        }
        let scale = isActive(pinch) ? pinch.scale : 1
        switch mode {
        case .idle:
            break
        case .undecided:
            if abs(log(scale)) > pinchThreshold {
                mode = .zoom
                applyZoom(scale: scale, centroid: centroid)
            } else if hypot(centroid.x - startCentroid.x, centroid.y - startCentroid.y) > scrollThreshold {
                mode = .scroll
                pointUnderFinger(centroid)
                flushPending()
                send(.scroll(at: cursor, dx: 0, dy: 0, phase: .began))
                scroll(from: startCentroid, to: centroid)
                lastCentroid = centroid
            }
        case .zoom:
            applyZoom(scale: scale, centroid: centroid)
        case .scroll:
            scroll(from: lastCentroid, to: centroid)
            lastCentroid = centroid
        }
    }

    /// Keeps the content point under the starting centroid under the current centroid.
    private func applyZoom(scale: CGFloat, centroid: CGPoint) {
        guard let canvas else { return }
        let center = CGPoint(x: canvas.bounds.midX, y: canvas.bounds.midY)
        zoom = min(max(startZoom * scale, 0.8), maxZoom)
        let ratio = zoom / startZoom
        offset = CGPoint(
            x: centroid.x - center.x - ratio * (startCentroid.x - center.x - startOffset.x),
            y: centroid.y - center.y - ratio * (startCentroid.y - center.y - startOffset.y))
        applyTransform()
    }

    /// Natural scrolling: content follows the fingers. Deltas are fractions of the visible frame.
    private func scroll(from previous: CGPoint, to current: CGPoint) {
        guard hasVideo else { return }
        let content = content
        let dx = -Double((current.x - previous.x) / (content.width * zoom))
        let dy = -Double((current.y - previous.y) / (content.height * zoom))
        pendingScroll = ((pendingScroll?.dx ?? 0) + dx, (pendingScroll?.dy ?? 0) + dy)
        startFlushing()
    }

    private func endTwoFinger() {
        flushPending()
        if mode == .scroll {
            send(.scroll(at: cursor, dx: 0, dy: 0, phase: .ended))
            if let canvas {
                let velocity = twoFingerPan.velocity(in: canvas)
                if hypot(velocity.x, velocity.y) >= momentumMinSpeed {
                    momentum = velocity
                    momentumStarted = false
                    startFlushing()
                }
            }
        }
        if mode == .zoom {
            pinched = true
            settleZoom(animated: true)
        }
        mode = .idle
    }

    /// Advances the coast by one display frame.
    private func stepMomentum(_ link: CADisplayLink) {
        guard var velocity = momentum, hasVideo else { return }
        let dt = CGFloat(max(link.targetTimestamp - link.timestamp, 1.0 / 120))
        velocity.x *= pow(momentumDecay, dt * 60)
        velocity.y *= pow(momentumDecay, dt * 60)
        let step = CGPoint(x: velocity.x * dt, y: velocity.y * dt)
        let content = content
        let dx = -Double(step.x / (content.width * zoom))
        let dy = -Double(step.y / (content.height * zoom))
        if hypot(step.x, step.y) < momentumStopStep {
            stopMomentum()
            return
        }
        send(.scroll(at: cursor, dx: dx, dy: dy, phase: momentumStarted ? .momentum : .momentumBegan))
        momentumStarted = true
        momentum = velocity
    }

    /// Ends a coast, e.g. because a finger touched down again.
    private func stopMomentum() {
        guard momentum != nil else { return }
        if momentumStarted { send(.scroll(at: cursor, dx: 0, dy: 0, phase: .momentumEnded)) }
        momentum = nil
        momentumStarted = false
    }

    // MARK: - Zoom state

    func resetZoom(animated: Bool) {
        pinched = false
        zoom = fitZoom
        offset = .zero
        if zoom > 1.001, let canvas {
            // The field a little above the middle: the buttons that follow it stay visible.
            let content = content, bounds = canvas.bounds
            let place = fieldPlace ?? cursor
            offset = clampedOffset(CGPoint(
                x: -zoom * (content.minX + place.x * content.width - bounds.midX),
                y: -zoom * (content.minY + place.y * content.height - bounds.midY) - bounds.height * 0.1), zoom: zoom)
        }
        applyTransform(animated: animated)
    }

    /// Re-clamps after a layout change (rotation, keyboard).
    func boundsDidChange() {
        guard mode == .idle else { return }
        settleZoom(animated: false)
    }

    private func settleZoom(animated: Bool) {
        if !pinched || zoom < 1.02 || abs(zoom / fitZoom - 1) < 0.02 {
            resetZoom(animated: animated)
        } else {
            offset = clampedOffset(offset, zoom: zoom)
            followCursor()
            applyTransform(animated: animated)
        }
    }

    /// When zoomed, pans the view so the cursor stays on screen.
    private func followCursor() {
        guard zoom > 1.001, let canvas else { return }
        let bounds = canvas.bounds
        let content = content
        let center = CGPoint(x: bounds.midX, y: bounds.midY)
        let point = CGPoint(x: content.minX + cursor.x * content.width, y: content.minY + cursor.y * content.height)
        let screen = CGPoint(x: center.x + offset.x + zoom * (point.x - center.x),
                             y: center.y + offset.y + zoom * (point.y - center.y))
        var shift = CGPoint.zero
        if screen.x < followMargin { shift.x = followMargin - screen.x }
        if screen.x > bounds.width - followMargin { shift.x = bounds.width - followMargin - screen.x }
        if screen.y < followMargin { shift.y = followMargin - screen.y }
        if screen.y > bounds.height - followMargin { shift.y = bounds.height - followMargin - screen.y }
        guard shift != .zero else { return }
        offset = clampedOffset(CGPoint(x: offset.x + shift.x, y: offset.y + shift.y), zoom: zoom)
        applyTransform()
    }

    /// Keeps the zoomed content covering the canvas, or centered on an axis where it is smaller.
    private func clampedOffset(_ proposed: CGPoint, zoom: CGFloat) -> CGPoint {
        guard let canvas else { return proposed }
        let bounds = canvas.bounds
        let content = content
        func axis(_ value: CGFloat, min contentMin: CGFloat, max contentMax: CGFloat, length: CGFloat) -> CGFloat {
            let center = length / 2
            let low = center + zoom * (contentMin - center)
            let high = center + zoom * (contentMax - center)
            if high - low <= length { return (length - (high - low)) / 2 - low }
            return min(max(value, length - high), -low)
        }
        return CGPoint(
            x: axis(proposed.x, min: content.minX, max: content.maxX, length: bounds.width),
            y: axis(proposed.y, min: content.minY, max: content.maxY, length: bounds.height))
    }

    private func applyTransform(animated: Bool = false) {
        guard let video else { return }
        // The video keeps its full size whatever the keyboard covers, so this is all that moves it.
        let full = fitted(in: fullSize).width
        let scale = full > 0 ? zoom * content.width / full : zoom
        let transform = CGAffineTransform(translationX: offset.x, y: offset.y).scaledBy(x: scale, y: scale)
        if animated {
            // No bounce, and it blends into a keyboard movement still under way.
            UIView.animate(springDuration: 0.35, bounce: 0, options: .allowUserInteraction) {
                video.transform = transform
            }
        } else {
            video.transform = transform
        }
        // The cursor lives inside the zoomed view; counter-scale it to keep its on-screen size.
        video.cursorScale = 1 / scale
        let zoomed = pinched && abs(zoom - fitZoom) > 0.001
        if zoomed != reportedZoomed {
            reportedZoomed = zoomed
            onZoomChange(zoomed)
        }
    }

    // MARK: - Coalescing (at most one move and one scroll per display frame)

    private func startFlushing() {
        if flushLink == nil { flushLink = DisplayLinkProxy.makeLink(for: self) }
        flushLink?.isPaused = false
    }

    func displayLinkFired(_ link: CADisplayLink) {
        flushPending()
        stepMomentum(link)
        if !isActive(move), !isActive(hold), mode == .idle, momentum == nil { link.isPaused = true }
    }

    private func flushPending() {
        if cursorDirty {
            cursorDirty = false
            send(.pointer(.move, cursor))
        }
        if let scroll = pendingScroll {
            pendingScroll = nil
            send(.scroll(at: cursor, dx: scroll.dx, dy: scroll.dy, phase: .changed))
        }
    }

    // MARK: - UIGestureRecognizerDelegate

    /// Any new touch stops a coast, like on a real trackpad.
    func gestureRecognizer(_ recognizer: UIGestureRecognizer, shouldReceive touch: UITouch) -> Bool {
        stopMomentum()
        if recognizer === tap { announce(touch) }
        return true
    }

    /// Sends the pointer ahead to where a finger lands: a browser told of the movement only with the
    /// click answers the click a frame later.
    private func announce(_ touch: UITouch) {
        landed = nil
        guard !aiming, mode == .idle, tap.numberOfTouches == 0, let canvas,
              CACurrentMediaTime() - lastClick > Self.doubleTapWithin,
              let place = place(under: touch.location(in: canvas))
        else { return }
        landed = place
        send(.pointer(.move, place))
    }

    func gestureRecognizer(
        _ recognizer: UIGestureRecognizer, shouldRecognizeSimultaneouslyWith other: UIGestureRecognizer
    ) -> Bool {
        let twoFinger: Set<ObjectIdentifier> = [ObjectIdentifier(pinch), ObjectIdentifier(twoFingerPan)]
        return twoFinger.contains(ObjectIdentifier(recognizer)) && twoFinger.contains(ObjectIdentifier(other))
    }
}
