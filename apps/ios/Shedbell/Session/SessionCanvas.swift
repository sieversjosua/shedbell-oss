import SwiftUI
import UIKit

/// UIKit host for the session: video, touch input, local zoom, and the hidden keyboard input.
final class SessionCanvasView: UIView {
    let video = VideoLayerView()
    let keyInput = KeyInputView()
    let passkeyQR = PasskeyQRDetector()
    /// Holds the video and takes the touches: this view minus what the shed keyboard covers. Moved
    /// here, in the keyboard's own animation, because SwiftUI's keyboard safe area jumps: it counts
    /// the accessory bar until the keyboard has left, then corrects itself without animating.
    private let stage = UIView()
    private(set) lazy var input = InputController(canvas: stage, video: video)
    /// How far the shed keyboard reaches into this view.
    var onKeyboardOverlap: @MainActor (CGFloat) -> Void = { _ in }

    /// Top of the shed keyboard in window coordinates, nil while it's away.
    private var keyboardTop: CGFloat?
    private var reportedOverlap: CGFloat = 0
    private var laidOutStage = CGSize.zero
    private var laidOutTop: CGFloat = 0

    init() {
        super.init(frame: .zero)
        backgroundColor = UIColor(Theme.background)
        // From iOS 26 on a zoomed window runs on beneath the glass bars and the keyboard.
        if #unavailable(iOS 26) {
            clipsToBounds = true
            stage.clipsToBounds = true
        }
        stage.isMultipleTouchEnabled = true
        // VoiceOver passes touches through, so the trackpad keeps working.
        video.isAccessibilityElement = true
        video.accessibilityLabel = "Shed window"
        video.accessibilityTraits = .allowsDirectInteraction
        video.accessibilityIdentifier = "sessionCanvas"
        stage.addSubview(video)
        addSubview(stage)
        // Draws nothing; a real (tiny) frame keeps it in the accessibility tree.
        keyInput.frame = CGRect(x: 0, y: 0, width: 1, height: 1)
        addSubview(keyInput)
        _ = input
        let detector = passkeyQR
        video.onFrameShown = { detector.offer($0) }
        video.onSizeChange = { [weak self] in self?.input.boundsDidChange() }
        NotificationCenter.default.addObserver(
            self, selector: #selector(keyboardWillChangeFrame(_:)),
            name: UIResponder.keyboardWillChangeFrameNotification, object: nil)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) is not supported") }

    override func layoutSubviews() {
        super.layoutSubviews()
        let top = convert(CGPoint.zero, to: nil).y
        let visible = keyboardTop.map { min(max($0 - top, 0), bounds.height) } ?? bounds.height
        stage.frame = CGRect(x: 0, y: 0, width: bounds.width, height: visible)
        let size = stage.bounds.size
        // The login fields take their room from this view, the keyboard only from the stage.
        let full = CGSize(width: bounds.width, height: bounds.width == input.fullSize.width ? max(bounds.height, input.fullSize.height) : bounds.height)
        if laidOutStage != size || input.fullSize != full {
            // SwiftUI makes room for the login fields in one step; the picture glides there.
            let glides = UIView.inheritedAnimationDuration == 0 && laidOutStage.width == size.width && video.videoSize != .zero
            if glides { video.center.y += laidOutTop - top }
            laidOutStage = size
            input.fullSize = full
            // The keyboard only moves the video. Its picture doesn't follow an animated resize: it
            // would swell and shrink against the zoom that makes up for it.
            video.bounds = CGRect(origin: .zero, size: full)
            let place = { [self] in
                video.center = CGPoint(x: stage.bounds.midX, y: stage.bounds.midY)
                input.boundsDidChange()
            }
            if glides {
                UIView.animate(springDuration: 0.35, bounce: 0, options: .allowUserInteraction, animations: place)
            } else {
                place()
            }
        }
        laidOutTop = top
        let overlap = bounds.height - visible
        if overlap != reportedOverlap {
            reportedOverlap = overlap
            onKeyboardOverlap(overlap)
        }
    }

    /// The answer field's keyboard stays with SwiftUI (see `SessionView`).
    @objc private func keyboardWillChangeFrame(_ notification: Notification) {
        guard keyInput.isFirstResponder || keyboardTop != nil, let window,
              let info = notification.userInfo,
              let end = info[UIResponder.keyboardFrameEndUserInfoKey] as? CGRect
        else { return }
        keyboardTop = end.intersects(window.bounds) ? end.minY : nil
        setNeedsLayout()
        let duration = info[UIResponder.keyboardAnimationDurationUserInfoKey] as? Double ?? 0.25
        let curve = info[UIResponder.keyboardAnimationCurveUserInfoKey] as? UInt ?? 7
        UIView.animate(
            withDuration: duration, delay: 0,
            options: UIView.AnimationOptions(rawValue: curve << 16)
        ) { self.layoutIfNeeded() }
    }

    override func didMoveToWindow() {
        super.didMoveToWindow()
        if window == nil { input.stop() }
    }
}

struct SessionCanvas: UIViewRepresentable {
    let playout: PlayoutBuffer?
    /// What the keyboard's login button offers.
    let loginOffer: LoginFill.Offer?
    /// Where the focused field is, as fractions of the window.
    let fieldPlace: CGPoint?
    let hasField: Bool
    let onLogin: @MainActor () -> Void
    @Binding var keyboardActive: Bool
    /// Bump to animate the zoom back to fit.
    let resetZoomToken: Int
    let onInput: @MainActor (InputEvent) -> Void
    let onFirstFrame: @MainActor () -> Void
    let onZoomChange: @MainActor (Bool) -> Void
    let onKeyboardOverlap: @MainActor (CGFloat) -> Void
    let onPasskeyLink: @MainActor (URL?) -> Void
    var diagnostics: Diagnostics?

    @MainActor
    final class Coordinator {
        var resetZoomToken = 0
        private var keyboardActive = false

        func setKeyboardActive(_ active: Bool, for input: KeyInputView) {
            // A redraw before UIKit reports a dismissal must not reopen the keyboard.
            guard active != keyboardActive else { return }
            keyboardActive = active
            // Changing focus inside updateUIView can re-enter SwiftUI's focus graph
            // and hang the main thread. Only apply the latest request after the update.
            DispatchQueue.main.async { [weak self, weak input] in
                guard self?.keyboardActive == active, let input, input.window != nil,
                      input.isFirstResponder != active else { return }
                if active {
                    _ = input.becomeFirstResponder()
                } else {
                    _ = input.resignFirstResponder()
                }
            }
        }
    }

    func makeCoordinator() -> Coordinator { Coordinator() }

    func makeUIView(context: Context) -> SessionCanvasView {
        context.coordinator.resetZoomToken = resetZoomToken
        return SessionCanvasView()
    }

    func updateUIView(_ view: SessionCanvasView, context: Context) {
        view.video.source = playout
        view.video.onFirstFrame = onFirstFrame
        view.passkeyQR.onChange = onPasskeyLink
        if let diagnostics, let playout {
            view.video.onFrameTiming = { frame, showMs in
                MainActor.assumeIsolated {
                    diagnostics.record(frame, showMs: showMs, playoutDelay: playout.currentDelay)
                }
            }
        }
        view.input.send = onInput
        view.input.fieldPlace = fieldPlace
        view.input.hasField = hasField
        view.input.onZoomChange = { zoomed in
            // Reported from inside gesture/layout callbacks; defer the SwiftUI state change.
            DispatchQueue.main.async { MainActor.assumeIsolated { onZoomChange(zoomed) } }
        }

        view.onKeyboardOverlap = { overlap in
            // Reported from layout; defer the SwiftUI state change.
            DispatchQueue.main.async { MainActor.assumeIsolated { onKeyboardOverlap(overlap) } }
        }

        let onInput = onInput
        view.keyInput.onText = { onInput(.text($0)) }
        view.keyInput.onPaste = { onInput(.paste($0)) }
        view.keyInput.onKey = { onInput(.key($0)) }
        view.keyInput.onLogin = onLogin
        view.keyInput.loginOffer = loginOffer
        let keyboard = $keyboardActive
        view.keyInput.onFocusChange = { focused in
            DispatchQueue.main.async {
                if keyboard.wrappedValue != focused { keyboard.wrappedValue = focused }
            }
        }

        context.coordinator.setKeyboardActive(keyboardActive, for: view.keyInput)

        if resetZoomToken != context.coordinator.resetZoomToken {
            context.coordinator.resetZoomToken = resetZoomToken
            view.input.resetZoom(animated: true)
        }
    }

    static func dismantleUIView(_ view: SessionCanvasView, coordinator: Coordinator) {
        view.input.stop()
    }
}
