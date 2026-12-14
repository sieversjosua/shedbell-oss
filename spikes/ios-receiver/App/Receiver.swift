import AVFoundation
import Foundation
import QuartzCore

/// Connects to the spike sender, decodes frames on the network thread, displays them immediately,
/// and measures latency against the source page's timestamp barcode.
final class Receiver: NSObject, ObservableObject {
    @Published var status = "idle"
    @Published var hud = ""
    @Published var connected = false

    private var client: OpaquePointer?
    private let decoder = H264Decoder()
    private weak var displayLayer: AVSampleBufferDisplayLayer?
    private var displayLink: CADisplayLink?
    private var reportTimer: Timer?
    private var server = ""
    /// Mac wall clock = phone wall clock + offset (ms).
    private var clockOffset = 0.0
    private var clockRtt = 0.0
    private var stats = IntervalStats()
    private var allLatencies: [Double] = []
    private var resolution = ""
    private let playout = PlayoutBuffer()
    private var lastShownMs: Double?
    /// `-adaptive NO` shows every frame as soon as it is decoded (for A/B runs).
    private let adaptive = UserDefaults.standard.object(forKey: "adaptive") == nil
        || UserDefaults.standard.bool(forKey: "adaptive")

    func attach(_ layer: AVSampleBufferDisplayLayer) {
        displayLayer = layer
        layer.videoGravity = .resizeAspect
    }

    func connect(to server: String) {
        self.server = server
        status = "syncing clock…"
        Task { @MainActor in
            do {
                (clockOffset, clockRtt) = try await syncClock()
                status = String(format: "clock offset %.1f ms (rtt %.1f ms), connecting…", clockOffset, clockRtt)
                try await startSession()
                connected = true
                startTimers()
            } catch {
                status = "failed: \(error.localizedDescription)"
            }
        }
    }

    func disconnect() {
        playout.reset()
        lastShownMs = nil
        reportTimer?.invalidate()
        displayLink?.invalidate()
        if let client { sb_client_free(client) }
        client = nil
        connected = false
        status = "idle"
    }

    // MARK: - Session setup

    private func syncClock() async throws -> (offset: Double, rtt: Double) {
        let url = URL(string: "http://\(server):8640/time")!
        var best: (offset: Double, rtt: Double)?
        for _ in 0..<20 {
            let t0 = Self.nowMs()
            let (data, _) = try await URLSession.shared.data(from: url)
            let t1 = Self.nowMs()
            guard let serverMs = Double(String(decoding: data, as: UTF8.self)) else { continue }
            let rtt = t1 - t0
            if best == nil || rtt < best!.rtt { best = (serverMs - (t0 + t1) / 2, rtt) }
        }
        guard let best else { throw URLError(.badServerResponse) }
        return best
    }

    private func startSession() async throws {
        let ctx = Unmanaged.passUnretained(self).toOpaque()
        var offerPtr: UnsafeMutablePointer<CChar>?
        guard let client = sb_client_new(server, ctx, frameCallback, logCallback, &offerPtr),
              let offerPtr else { throw URLError(.cannotConnectToHost) }
        self.client = client
        let offer = String(cString: offerPtr)
        sb_string_free(offerPtr)

        var request = URLRequest(url: URL(string: "http://\(server):8640/offer")!)
        request.httpMethod = "POST"
        request.setValue("application/json", forHTTPHeaderField: "content-type")
        request.httpBody = Data(offer.utf8)
        let (answer, _) = try await URLSession.shared.data(for: request)
        let ok = String(decoding: answer, as: UTF8.self).withCString { sb_client_start(client, $0) }
        if !ok { throw URLError(.badServerResponse) }
    }

    private func startTimers() {
        let link = CADisplayLink(target: self, selector: #selector(tick(_:)))
        link.preferredFrameRateRange = CAFrameRateRange(minimum: 60, maximum: 120, preferred: 120)
        link.add(to: .main, forMode: .common)
        displayLink = link
        reportTimer = Timer.scheduledTimer(withTimeInterval: 1, repeats: true) { [weak self] _ in
            self?.report()
        }
    }

    // MARK: - Per frame (called on the Rust receive thread)

    fileprivate func handleFrame(_ data: UnsafeBufferPointer<UInt8>, rtpMs: Double, receivedMs: Double) {
        guard let pixelBuffer = decoder.decode(data) else { return }
        let decodedMs = Self.nowMs()
        let sourceMs = Barcode.read(pixelBuffer, aroundMs: decodedMs + clockOffset)
        playout.push(DecodedFrame(
            pixelBuffer: pixelBuffer, rtpMs: rtpMs, receivedMs: receivedMs,
            decodedMs: decodedMs, sourceMs: sourceMs))
    }

    // MARK: - Per display refresh (main thread)

    @objc private func tick(_ link: CADisplayLink) {
        // A frame enqueued now appears at the link's target timestamp.
        let showMs = Self.nowMs() + (link.targetTimestamp - CACurrentMediaTime()) * 1000
        guard let (frame, skipped) = playout.take(dueBy: adaptive ? showMs : .infinity),
              let sample = Self.displaySample(frame.pixelBuffer),
              let renderer = displayLayer?.sampleBufferRenderer else { return }
        if renderer.status == .failed { renderer.flush() }
        renderer.enqueue(sample)

        resolution = "\(CVPixelBufferGetWidth(frame.pixelBuffer))x\(CVPixelBufferGetHeight(frame.pixelBuffer))"
        stats.frames += 1
        stats.skipped += skipped
        stats.arrivals.append(frame.receivedMs)
        stats.decodeMs.append(frame.decodedMs - frame.receivedMs)
        stats.rxToDisplay.append(showMs - frame.receivedMs)
        if let last = lastShownMs { stats.displayIntervals.append(showMs - last) }
        lastShownMs = showMs
        if let sourceMs = frame.sourceMs {
            let latency = showMs + clockOffset - sourceMs
            stats.latencies.append(latency)
            stats.sourceToRx.append(frame.receivedMs + clockOffset - sourceMs)
            allLatencies.append(latency)
        } else {
            stats.undecodable += 1
        }
    }

    private static func displaySample(_ pixelBuffer: CVPixelBuffer) -> CMSampleBuffer? {
        var format: CMVideoFormatDescription?
        CMVideoFormatDescriptionCreateForImageBuffer(
            allocator: kCFAllocatorDefault, imageBuffer: pixelBuffer, formatDescriptionOut: &format)
        guard let format else { return nil }
        var timing = CMSampleTimingInfo(
            duration: .invalid, presentationTimeStamp: CMClockGetTime(CMClockGetHostTimeClock()),
            decodeTimeStamp: .invalid)
        var sample: CMSampleBuffer?
        CMSampleBufferCreateReadyWithImageBuffer(
            allocator: kCFAllocatorDefault, imageBuffer: pixelBuffer, formatDescription: format,
            sampleTiming: &timing, sampleBufferOut: &sample)
        guard let sample,
              let attachments = CMSampleBufferGetSampleAttachmentsArray(sample, createIfNecessary: true)
        else { return nil }
        let dict = unsafeBitCast(CFArrayGetValueAtIndex(attachments, 0), to: CFMutableDictionary.self)
        CFDictionarySetValue(
            dict,
            Unmanaged.passUnretained(kCMSampleAttachmentKey_DisplayImmediately).toOpaque(),
            Unmanaged.passUnretained(kCFBooleanTrue).toOpaque())
        return sample
    }

    // MARK: - Reporting

    private func report() {
        let s = stats
        stats = IntervalStats()
        let intervals = zip(s.arrivals.dropFirst(), s.arrivals).map { $0 - $1 }
        // A hitch is a displayed-frame gap well above the stream's normal spacing.
        let typical = pct(s.displayIntervals, 50) ?? 17
        let hitches = s.displayIntervals.filter { $0 > typical * 1.6 }.count
        let delay = playout.currentDelay
        let r: [String: Any?] = [
            "adaptive": adaptive,
            "playout_delay_ms": (delay * 10).rounded() / 10,
            "hitches": hitches,
            "display_sd_ms": stddev(s.displayIntervals),
            "skipped": s.skipped,
            "client": "ios",
            "fps": s.frames,
            "lat_p50": pct(s.latencies, 50), "lat_p95": pct(s.latencies, 95), "lat_max": pct(s.latencies, 100),
            "src_to_rx_p50": pct(s.sourceToRx, 50),
            "rx_to_display_p50": pct(s.rxToDisplay, 50),
            "decode_ms": pct(s.decodeMs, 50),
            "interval_sd_ms": stddev(intervals),
            "stutters": intervals.filter { $0 > 33 }.count,  // network arrival gaps
            "undecodable": s.undecodable,
            "res": resolution,
            "clock_rtt_ms": clockRtt,
            "all_n": allLatencies.count,
            "all_p50": pct(allLatencies, 50), "all_p95": pct(allLatencies, 95), "all_p99": pct(allLatencies, 99),
        ]
        let fmt = { (v: Double?) in v.map { String(format: "%.1f", $0) } ?? "–" }
        hud = """
        \(s.frames) fps  \(resolution)
        latency p50 \(fmt(pct(s.latencies, 50)))  p95 \(fmt(pct(s.latencies, 95))) ms
        src→rx \(fmt(pct(s.sourceToRx, 50)))  rx→display \(fmt(pct(s.rxToDisplay, 50)))  decode \(fmt(pct(s.decodeMs, 50))) ms
        \(adaptive ? "adaptive" : "immediate") delay \(fmt(delay)) ms  hitches \(hitches)  display sd \(fmt(stddev(s.displayIntervals)))
        arrival sd \(fmt(stddev(intervals))) ms  net gaps \(intervals.filter { $0 > 33 }.count)  skipped \(s.skipped)
        run p50 \(fmt(pct(allLatencies, 50)))  p95 \(fmt(pct(allLatencies, 95)))  n=\(allLatencies.count)
        """
        var request = URLRequest(url: URL(string: "http://\(server):8640/report")!)
        request.httpMethod = "POST"
        request.setValue("application/json", forHTTPHeaderField: "content-type")
        request.httpBody = try? JSONSerialization.data(withJSONObject: r.compactMapValues { $0 })
        URLSession.shared.dataTask(with: request).resume()
    }

    fileprivate func log(_ message: String) {
        DispatchQueue.main.async { self.status = message }
    }

    static func nowMs() -> Double { Date().timeIntervalSince1970 * 1000 }
}

private struct IntervalStats {
    var frames = 0
    var undecodable = 0
    var latencies: [Double] = []
    var sourceToRx: [Double] = []
    var rxToDisplay: [Double] = []
    var decodeMs: [Double] = []
    var arrivals: [Double] = []
    var displayIntervals: [Double] = []
    var skipped = 0
}

private func pct(_ values: [Double], _ p: Double) -> Double? {
    guard !values.isEmpty else { return nil }
    let sorted = values.sorted()
    let index = min(sorted.count - 1, Int(p / 100 * Double(sorted.count)))
    return (sorted[index] * 10).rounded() / 10
}

private func stddev(_ values: [Double]) -> Double? {
    guard values.count > 1 else { return nil }
    let mean = values.reduce(0, +) / Double(values.count)
    let variance = values.map { ($0 - mean) * ($0 - mean) }.reduce(0, +) / Double(values.count)
    return (variance.squareRoot() * 10).rounded() / 10
}

private let frameCallback: SbFrameCallback = { ctx, data, len, _, rtpMs, receivedMs in
    guard let ctx, let data else { return }
    let receiver = Unmanaged<Receiver>.fromOpaque(ctx).takeUnretainedValue()
    receiver.handleFrame(UnsafeBufferPointer(start: data, count: len), rtpMs: rtpMs, receivedMs: receivedMs)
}

private let logCallback: SbLogCallback = { ctx, message in
    guard let ctx, let message else { return }
    Unmanaged<Receiver>.fromOpaque(ctx).takeUnretainedValue().log(String(cString: message))
}

/// Reads the source page's timestamp barcode from the luma plane (layout: see source.html).
enum Barcode {
    static let blocks = 34

    static func read(_ pixelBuffer: CVPixelBuffer, aroundMs now: Double) -> Double? {
        CVPixelBufferLockBaseAddress(pixelBuffer, .readOnly)
        defer { CVPixelBufferUnlockBaseAddress(pixelBuffer, .readOnly) }
        let width = CVPixelBufferGetWidthOfPlane(pixelBuffer, 0)
        let height = CVPixelBufferGetHeightOfPlane(pixelBuffer, 0)
        let stride = CVPixelBufferGetBytesPerRowOfPlane(pixelBuffer, 0)
        guard let base = CVPixelBufferGetBaseAddressOfPlane(pixelBuffer, 0) else { return nil }
        let row = base.advanced(by: (height / 2) * stride).assumingMemoryBound(to: UInt8.self)
        func bit(_ i: Int) -> Bool { row[Int((Double(i) + 0.5) * Double(width) / Double(blocks))] > 128 }

        guard bit(0), !bit(blocks - 1) else { return nil }
        var value: UInt32 = 0
        for i in 1...32 { value = (value << 1) | (bit(i) ? 1 : 0) }
        let ts24 = Int(value >> 8)
        let check = Int(value & 0xff)
        let expected = (((ts24 & 0xff) + 3 * ((ts24 >> 8) & 0xff) + 7 * (ts24 >> 16)) & 0xff) ^ 0x5a
        guard check == expected else { return nil }
        let wrap = Double(0x1000000)
        var ms = now - now.truncatingRemainder(dividingBy: wrap) + Double(ts24)
        if ms > now + 1000 { ms -= wrap }
        return ms
    }
}
