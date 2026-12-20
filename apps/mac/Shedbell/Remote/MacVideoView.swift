import AVFoundation
import AppKit
import OSLog
import SwiftUI

/// The other machine's screen, drawn at the window's size, taking this Mac's mouse, trackpad and
/// keyboard while it has focus. Frames come from a `PlayoutBuffer`, paced by the display link, into
/// an AVSampleBufferDisplayLayer with DisplayImmediately (no layer-side buffering).
final class MacVideoView: NSView {
    var source: PlayoutBuffer? {
        didSet { if source !== oldValue { hasShownFrame = false } }
    }
    var onFirstFrame: () -> Void = {}
    var onInput: (InputEvent) -> Void = { _ in }
    /// ⌘V: paste this Mac's clipboard there.
    var onPaste: () -> Void = {}

    private(set) var videoSize: CGSize = .zero
    private var displayLink: CADisplayLink?
    private var hasShownFrame = false
    private var format: CMVideoFormatDescription?
    private var tracking: NSTrackingArea?
    private var buttonDown: InputEvent.Button?

    private var displayLayer: AVSampleBufferDisplayLayer {
        // swiftlint:disable:next force_cast
        layer as! AVSampleBufferDisplayLayer
    }

    override init(frame: NSRect) {
        super.init(frame: frame)
        wantsLayer = true
        layerContentsRedrawPolicy = .never
        displayLayer.videoGravity = .resizeAspect
        displayLayer.backgroundColor = NSColor.black.cgColor
    }

    override func makeBackingLayer() -> CALayer {
        AVSampleBufferDisplayLayer()
    }

    override var wantsUpdateLayer: Bool { true }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) is not supported") }

    private static let log = Logger(subsystem: "com.shedbell.mac", category: "video")

    override var isFlipped: Bool { true }
    override var acceptsFirstResponder: Bool { true }
    override func acceptsFirstMouse(for event: NSEvent?) -> Bool { true }

    /// Where the video is drawn inside `bounds` (aspect fit).
    var contentRect: CGRect {
        guard videoSize.width > 0, videoSize.height > 0 else { return bounds }
        return AVMakeRect(aspectRatio: videoSize, insideRect: bounds)
    }

    override func viewDidMoveToWindow() {
        super.viewDidMoveToWindow()
        displayLink?.invalidate()
        displayLink = nil
        guard let window else { return }
        let link = displayLink(target: self, selector: #selector(step(_:)))
        link.add(to: .main, forMode: .common)
        displayLink = link
        window.acceptsMouseMovedEvents = true
        window.makeFirstResponder(self)
    }

    override func updateTrackingAreas() {
        super.updateTrackingAreas()
        if let tracking { removeTrackingArea(tracking) }
        let area = NSTrackingArea(
            rect: .zero, options: [.mouseMoved, .activeInKeyWindow, .inVisibleRect, .cursorUpdate],
            owner: self, userInfo: nil)
        addTrackingArea(area)
        tracking = area
    }

    // MARK: - Frames

    @objc private func step(_ link: CADisplayLink) {
        guard let source else { return }
        let showMs = WallClock.nowMs() + (link.targetTimestamp - CACurrentMediaTime()) * 1000
        guard let frame = source.take(dueBy: showMs), let sample = displaySample(frame.pixelBuffer) else { return }
        let renderer = displayLayer.sampleBufferRenderer
        if renderer.status == .failed { renderer.flush() }
        renderer.enqueue(sample)
        let size = CGSize(
            width: CVPixelBufferGetWidth(frame.pixelBuffer), height: CVPixelBufferGetHeight(frame.pixelBuffer))
        if size != videoSize { videoSize = size }
        if !hasShownFrame {
            hasShownFrame = true
            Self.log.notice("first frame \(Int(size.width))x\(Int(size.height))")
            onFirstFrame()
        }
    }

    private func displaySample(_ pixelBuffer: CVPixelBuffer) -> CMSampleBuffer? {
        if format.map({ !CMVideoFormatDescriptionMatchesImageBuffer($0, imageBuffer: pixelBuffer) }) ?? true {
            format = nil
            CMVideoFormatDescriptionCreateForImageBuffer(
                allocator: kCFAllocatorDefault, imageBuffer: pixelBuffer, formatDescriptionOut: &format)
        }
        guard let format else { return nil }
        var timing = CMSampleTimingInfo(
            duration: .invalid, presentationTimeStamp: CMClockGetTime(CMClockGetHostTimeClock()),
            decodeTimeStamp: .invalid)
        var sample: CMSampleBuffer?
        CMSampleBufferCreateReadyWithImageBuffer(
            allocator: kCFAllocatorDefault, imageBuffer: pixelBuffer, formatDescription: format,
            sampleTiming: &timing, sampleBufferOut: &sample)
        guard let sample,
              let attachments = CMSampleBufferGetSampleAttachmentsArray(sample, createIfNecessary: true),
              CFArrayGetCount(attachments) > 0
        else { return nil }
        let dictionary = unsafeBitCast(CFArrayGetValueAtIndex(attachments, 0), to: CFMutableDictionary.self)
        CFDictionarySetValue(
            dictionary,
            Unmanaged.passUnretained(kCMSampleAttachmentKey_DisplayImmediately).toOpaque(),
            Unmanaged.passUnretained(kCFBooleanTrue).toOpaque())
        return sample
    }

    // MARK: - Mouse

    /// The event's position as a fraction of the video frame, or nil outside it.
    private func point(_ event: NSEvent, clamped: Bool = false) -> CGPoint? {
        let local = convert(event.locationInWindow, from: nil)
        let rect = contentRect
        guard rect.width > 0, rect.height > 0 else { return nil }
        var x = (local.x - rect.minX) / rect.width
        var y = (local.y - rect.minY) / rect.height
        if clamped {
            x = min(max(x, 0), 1)
            y = min(max(y, 0), 1)
        } else if !(0...1).contains(x) || !(0...1).contains(y) {
            return nil
        }
        return CGPoint(x: x, y: y)
    }

    override func mouseMoved(with event: NSEvent) {
        guard buttonDown == nil, hasShownFrame, let p = point(event) else { return }
        onInput(.pointer(.move, p))
    }

    override func mouseDown(with event: NSEvent) { press(event, .left) }
    override func rightMouseDown(with event: NSEvent) { press(event, .right) }
    override func mouseDragged(with event: NSEvent) { drag(event, .left) }
    override func rightMouseDragged(with event: NSEvent) { drag(event, .right) }
    override func mouseUp(with event: NSEvent) { release(event, .left) }
    override func rightMouseUp(with event: NSEvent) { release(event, .right) }

    private func press(_ event: NSEvent, _ button: InputEvent.Button) {
        window?.makeFirstResponder(self)
        guard hasShownFrame, let p = point(event) else { return }
        buttonDown = button
        onInput(.pointer(.down, p, button))
    }

    private func drag(_ event: NSEvent, _ button: InputEvent.Button) {
        guard buttonDown == button, let p = point(event, clamped: true) else { return }
        onInput(.pointer(.move, p, button))
    }

    private func release(_ event: NSEvent, _ button: InputEvent.Button) {
        guard buttonDown == button, let p = point(event, clamped: true) else { return }
        buttonDown = nil
        onInput(.pointer(.up, p, button))
    }

    override func scrollWheel(with event: NSEvent) {
        guard hasShownFrame, let p = point(event, clamped: true) else { return }
        let rect = contentRect
        // Line-based wheels report lines; about 12 points each.
        let scale: CGFloat = event.hasPreciseScrollingDeltas ? 1 : 12
        let dx = -event.scrollingDeltaX * scale / rect.width
        let dy = -event.scrollingDeltaY * scale / rect.height
        let phase: InputEvent.ScrollPhase? = switch (event.phase, event.momentumPhase) {
        case (.began, _), (.mayBegin, _): .began
        case (.changed, _): .changed
        case (.ended, _), (.cancelled, _): .ended
        case (_, .began): .momentumBegan
        case (_, .changed): .momentum
        case (_, .ended), (_, .cancelled): .momentumEnded
        default: nil
        }
        if dx == 0, dy == 0, phase == nil { return }
        onInput(.scroll(at: p, dx: Double(dx), dy: Double(dy), phase: phase))
    }

    // MARK: - Keyboard

    /// Shortcuts go to the other machine, not to this app's menus.
    override func performKeyEquivalent(with event: NSEvent) -> Bool {
        guard window?.firstResponder === self, event.type == .keyDown else {
            return super.performKeyEquivalent(with: event)
        }
        keyDown(with: event)
        return true
    }

    override func keyDown(with event: NSEvent) {
        guard hasShownFrame else { return }
        let mods = Self.mods(event.modifierFlags)
        if let name = Self.named[event.keyCode] {
            onInput(.keyCombo(name, mods: mods))
            return
        }
        let flags = event.modifierFlags.intersection(.deviceIndependentFlagsMask)
        if flags.contains(.command) || flags.contains(.control) {
            // ⌘ alone: no Shift or Option, and the layout's shortcut keys (Latin ones on Cyrillic).
            let unmodified = event.characters(byApplyingModifiers: .command)
            guard let key = Self.shortcutKey(unmodified: unmodified, keyCode: event.keyCode) else { return }
            if key == "v", mods == ["cmd"] {
                onPaste()
                return
            }
            onInput(.keyCombo(key, mods: mods))
            return
        }
        // Typed text, including ⌥ and dead-key characters, as this Mac's layout produced it.
        guard let text = event.characters, !text.isEmpty,
              !text.unicodeScalars.contains(where: { $0.properties.generalCategory == .control })
        else { return }
        onInput(.text(text))
    }

    private static func mods(_ flags: NSEvent.ModifierFlags) -> [String] {
        var mods: [String] = []
        if flags.contains(.command) { mods.append("cmd") }
        if flags.contains(.shift) { mods.append("shift") }
        if flags.contains(.option) { mods.append("alt") }
        if flags.contains(.control) { mods.append("ctrl") }
        return mods
    }

    /// The key of a shortcut as the daemon names it: what the key types with ⌘ alone on this Mac's
    /// layout, so ⌘⇧] goes out as `]` plus shift. `charactersIgnoringModifiers` keeps Shift
    /// (`}`), which the daemon rejects. A base character the daemon doesn't know (`ü` on German)
    /// goes by the key's US position instead, which the daemon presses as such.
    static func shortcutKey(unmodified: String?, keyCode: UInt16) -> String? {
        let accepted = "`-=[]\\;',./"
        if let key = unmodified?.lowercased(), key.count == 1, let c = key.first {
            if c == " " { return "space" }
            if (c.isASCII && (c.isLetter || c.isNumber)) || accepted.contains(c) { return key }
        }
        return usPosition[keyCode]
    }

    /// Digit and punctuation keys by virtual key code, as on a US keyboard.
    private static let usPosition: [UInt16: String] = [
        18: "1", 19: "2", 20: "3", 21: "4", 23: "5", 22: "6", 26: "7", 28: "8", 25: "9", 29: "0",
        50: "`", 27: "-", 24: "=", 33: "[", 30: "]", 42: "\\", 41: ";", 39: "'", 43: ",", 47: ".", 44: "/",
    ]

    /// Keys sent by name, by virtual key code.
    private static let named: [UInt16: String] = [
        36: "enter", 76: "enter", 51: "backspace", 48: "tab", 53: "escape",
        123: "left", 124: "right", 125: "down", 126: "up",
        117: "delete", 115: "home", 119: "end", 116: "pageup", 121: "pagedown",
        122: "f1", 120: "f2", 99: "f3", 118: "f4", 96: "f5", 97: "f6",
        98: "f7", 100: "f8", 101: "f9", 109: "f10", 103: "f11", 111: "f12",
    ]
}

/// SwiftUI wrapper; the session supplies frames and receives input.
struct MacVideo: NSViewRepresentable {
    let session: MacSession
    /// Passed as a value so SwiftUI updates the view when a reconnect brings a new buffer.
    let playout: PlayoutBuffer?

    func makeNSView(context: Context) -> MacVideoView {
        let view = MacVideoView(frame: .zero)
        view.onInput = { [weak session] in session?.send($0) }
        view.onPaste = { [weak session] in session?.pasteLocalClipboard() }
        view.onFirstFrame = { [weak session] in session?.didShowFirstFrame() }
        view.source = playout
        return view
    }

    func updateNSView(_ view: MacVideoView, context: Context) {
        view.source = playout
    }
}
