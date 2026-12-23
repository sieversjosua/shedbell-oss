import AVFoundation
import UIKit

/// Shows decoded frames from a `PlayoutBuffer` through AVSampleBufferDisplayLayer with
/// DisplayImmediately (no layer-side buffering): those due when they arrive at once, others when a
/// display link finds them due.
final class VideoLayerView: UIView, DisplayLinkTarget {
    override class var layerClass: AnyClass { AVSampleBufferDisplayLayer.self }

    /// Frames for the current connection. The last shown frame stays up across reconnects.
    var source: PlayoutBuffer? {
        didSet {
            guard source !== oldValue else { return }
            hasShownFrame = false
            oldValue?.onArrival(nil)
            source?.onArrival { [weak self] in
                DispatchQueue.main.async { MainActor.assumeIsolated { self?.show(dueBy: WallClock.nowMs()) } }
            }
        }
    }
    var onFirstFrame: @MainActor () -> Void = {}
    /// The window on the shed changed its shape.
    var onSizeChange: @MainActor () -> Void = {}
    /// Every frame put on screen, e.g. for QR detection. Must return quickly.
    var onFrameShown: (CVPixelBuffer) -> Void = { _ in }
    /// Every frame put on screen with the time it appears (phone wall clock); diagnostics only.
    var onFrameTiming: ((DecodedFrame, Double) -> Void)?

    /// Pixel size of the stream (the shed window), zero until the first frame.
    private(set) var videoSize: CGSize = .zero {
        didSet { layoutCursor() }
    }

    /// Mouse cursor, normalized to the frame. Drawn here rather than captured on the shed, so it
    /// moves with the finger instead of a network round trip later.
    var cursor = CGPoint(x: 0.5, y: 0.5) {
        didSet { layoutCursor() }
    }
    /// Counter-scale for the local zoom so the cursor keeps its on-screen size.
    var cursorScale: CGFloat = 1 {
        didSet { layoutCursor() }
    }
    /// A view, so that it follows the video through the keyboard animation.
    private let cursorView = UIView(frame: CGRect(x: 0, y: 0, width: 12, height: 19))
    private let cursorLayer = CAShapeLayer()
    private let tapMark = UIView(frame: CGRect(x: 0, y: 0, width: 36, height: 36))

    /// Where the video is drawn inside `bounds` (aspect fit), in this view's coordinates.
    var contentRect: CGRect {
        guard videoSize.width > 0, videoSize.height > 0 else { return bounds }
        return AVMakeRect(aspectRatio: videoSize, insideRect: bounds)
    }

    private var displayLink: CADisplayLink?
    private var hasShownFrame = false
    private var format: CMVideoFormatDescription?

    private var displayLayer: AVSampleBufferDisplayLayer {
        unsafeDowncast(layer, to: AVSampleBufferDisplayLayer.self)
    }

    override init(frame: CGRect) {
        super.init(frame: frame)
        displayLayer.videoGravity = .resizeAspect
        backgroundColor = UIColor(Theme.background)
        isUserInteractionEnabled = false
        setUpCursor()
    }

    override func layoutSubviews() {
        super.layoutSubviews()
        layoutCursor()
    }

    private func setUpCursor() {
        // Classic arrow, tip at the origin, 12 × 19 pt.
        let arrow = UIBezierPath()
        arrow.move(to: .zero)
        arrow.addLine(to: CGPoint(x: 0, y: 16))
        arrow.addLine(to: CGPoint(x: 4.2, y: 12.2))
        arrow.addLine(to: CGPoint(x: 7, y: 18.6))
        arrow.addLine(to: CGPoint(x: 9.6, y: 17.5))
        arrow.addLine(to: CGPoint(x: 6.9, y: 11.3))
        arrow.addLine(to: CGPoint(x: 12, y: 11.3))
        arrow.close()
        cursorLayer.path = arrow.cgPath
        cursorLayer.fillColor = UIColor.black.cgColor
        cursorLayer.strokeColor = UIColor.white.cgColor
        cursorLayer.lineWidth = 1.2
        cursorLayer.lineJoin = .round
        cursorLayer.shadowColor = UIColor.black.cgColor
        cursorLayer.shadowOpacity = 0.35
        cursorLayer.shadowRadius = 1.5
        cursorLayer.shadowOffset = CGSize(width: 0, height: 1)
        cursorView.layer.anchorPoint = .zero
        cursorView.layer.addSublayer(cursorLayer)
        cursorView.alpha = 0
        addSubview(cursorView)
        tapMark.backgroundColor = UIColor.black.withAlphaComponent(0.18)
        tapMark.layer.cornerRadius = 18
        // Seen on dark pages too.
        tapMark.layer.borderWidth = 1.5
        tapMark.layer.borderColor = UIColor.white.withAlphaComponent(0.7).cgColor
        tapMark.alpha = 0
        addSubview(tapMark)
    }

    /// The cursor shows only while the human aims with it.
    func showCursor(_ shown: Bool) {
        UIView.animate(withDuration: shown ? 0.1 : 0.3, delay: 0, options: .beginFromCurrentState) {
            self.cursorView.alpha = shown ? 1 : 0
        }
    }

    /// Where a tap clicked, right away: the page answers a round trip later.
    func showTap() {
        let content = contentRect
        tapMark.center = CGPoint(
            x: content.minX + cursor.x * content.width, y: content.minY + cursor.y * content.height)
        tapMark.transform = CGAffineTransform(scaleX: cursorScale * 0.6, y: cursorScale * 0.6)
        tapMark.alpha = 1
        UIView.animate(withDuration: 0.35, delay: 0, options: .curveEaseOut) {
            self.tapMark.transform = CGAffineTransform(scaleX: self.cursorScale, y: self.cursorScale)
            self.tapMark.alpha = 0
        }
    }

    private func layoutCursor() {
        let content = contentRect
        cursorView.isHidden = videoSize == .zero
        cursorView.center = CGPoint(
            x: content.minX + cursor.x * content.width, y: content.minY + cursor.y * content.height)
        cursorView.transform = CGAffineTransform(scaleX: cursorScale, y: cursorScale)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) is not supported") }

    override func didMoveToWindow() {
        super.didMoveToWindow()
        if window == nil {
            displayLink?.invalidate()
            displayLink = nil
        } else if displayLink == nil {
            displayLink = DisplayLinkProxy.makeLink(for: self)
        }
    }

    func displayLinkFired(_ link: CADisplayLink) {
        // A frame enqueued now appears at the link's target timestamp.
        show(dueBy: WallClock.nowMs() + (link.targetTimestamp - CACurrentMediaTime()) * 1000)
    }

    private func show(dueBy showMs: Double) {
        guard let source, let frame = source.take(dueBy: showMs), let sample = displaySample(frame.pixelBuffer) else { return }
        let renderer = displayLayer.sampleBufferRenderer
        if renderer.status == .failed { renderer.flush() }
        renderer.enqueue(sample)
        onFrameShown(frame.pixelBuffer)
        onFrameTiming?(frame, showMs)

        let size = CGSize(
            width: CVPixelBufferGetWidth(frame.pixelBuffer), height: CVPixelBufferGetHeight(frame.pixelBuffer))
        if size != videoSize {
            videoSize = size
            onSizeChange()
        }
        if !hasShownFrame {
            hasShownFrame = true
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
}
