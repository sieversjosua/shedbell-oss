import CoreVideo
import Foundation

/// Measures what the user sees, for benchmarks: frames shown, display hitches, playout delay and,
/// with the bench test page on the shed, glass-to-glass latency read from its timestamp barcode.
/// Off unless launched with `-diagnostics YES`. Reports once a second to `/v1/debug/report`.
@MainActor
final class Diagnostics {
    static var isEnabled: Bool { UserDefaults.standard.bool(forKey: "diagnostics") }

    private let client: ShedClient
    private let requestID: String
    /// Shed wall clock = phone wall clock + offset (ms).
    private var clockOffset = 0.0
    private var clockRtt = 0.0
    private var interval = Interval()
    private var all: [Double] = []
    private var lastShown: Double?
    /// Only the first frame showing a new source timestamp counts; repeats of a static page would
    /// otherwise look like huge latency.
    private var lastSource: Double?
    private var timer: Timer?

    init(client: ShedClient, requestID: String) {
        self.client = client
        self.requestID = requestID
    }

    func start() {
        Task { await syncClock() }
        timer = Timer.scheduledTimer(withTimeInterval: 1, repeats: true) { [weak self] _ in
            MainActor.assumeIsolated { self?.report() }
        }
    }

    func stop() {
        timer?.invalidate()
        timer = nil
    }

    /// Called for every frame put on screen; `showMs` is when it appears (phone wall clock).
    func record(_ frame: DecodedFrame, showMs: Double, playoutDelay: Double) {
        interval.frames += 1
        interval.rxToDisplay.append(showMs - frame.receivedMs)
        interval.decode.append(frame.decodedMs - frame.receivedMs)
        interval.delay = playoutDelay
        if let last = lastShown { interval.gaps.append(showMs - last) }
        lastShown = showMs
        if let source = BenchBarcode.read(frame.pixelBuffer, aroundMs: showMs + clockOffset), source != lastSource {
            lastSource = source
            let latency = showMs + clockOffset - source
            interval.latency.append(latency)
            all.append(latency)
        }
    }

    private func syncClock() async {
        var best: (offset: Double, rtt: Double)?
        for _ in 0..<15 {
            let t0 = WallClock.nowMs()
            guard let server = try? await client.serverTime() else { continue }
            let t1 = WallClock.nowMs()
            if best == nil || t1 - t0 < best!.rtt { best = (server - (t0 + t1) / 2, t1 - t0) }
        }
        if let best { (clockOffset, clockRtt) = best }
    }

    private func report() {
        let s = interval
        interval = Interval()
        let typical = percentile(s.gaps, 50) ?? 17
        let body: [String: Any?] = [
            "client": "shedbell-ios",
            "fps": s.frames,
            "lat_p50": percentile(s.latency, 50), "lat_p95": percentile(s.latency, 95),
            "lat_max": percentile(s.latency, 100),
            "rx_to_display_p50": percentile(s.rxToDisplay, 50),
            "decode_ms": percentile(s.decode, 50),
            "playout_delay_ms": (s.delay * 10).rounded() / 10,
            "hitches": s.gaps.filter { $0 > typical * 1.6 }.count,
            "display_sd_ms": stddev(s.gaps),
            "clock_rtt_ms": clockRtt,
            "all_n": all.count, "all_p50": percentile(all, 50), "all_p95": percentile(all, 95),
            "all_p99": percentile(all, 99),
        ]
        let json = (try? JSONSerialization.data(withJSONObject: body.compactMapValues { $0 })) ?? Data()
        let client = client, requestID = requestID
        Task.detached { try? await client.report(requestID: requestID, json: json) }
    }

    private struct Interval {
        var frames = 0
        var latency: [Double] = []
        var rxToDisplay: [Double] = []
        var decode: [Double] = []
        var gaps: [Double] = []
        var delay = 0.0
    }
}

private func percentile(_ values: [Double], _ p: Double) -> Double? {
    guard !values.isEmpty else { return nil }
    let sorted = values.sorted()
    return (sorted[min(sorted.count - 1, Int(p / 100 * Double(sorted.count)))] * 10).rounded() / 10
}

private func stddev(_ values: [Double]) -> Double? {
    guard values.count > 1 else { return nil }
    let mean = values.reduce(0, +) / Double(values.count)
    let variance = values.map { ($0 - mean) * ($0 - mean) }.reduce(0, +) / Double(values.count)
    return (variance.squareRoot() * 10).rounded() / 10
}

/// Reads the bench page's timestamp barcode (scripts/bench-source.html): 34 blocks across the
/// middle row, [white][32 bits][black], data = (ms & 0xffffff) << 8 | checksum.
enum BenchBarcode {
    static func read(_ pixelBuffer: CVPixelBuffer, aroundMs now: Double) -> Double? {
        CVPixelBufferLockBaseAddress(pixelBuffer, .readOnly)
        defer { CVPixelBufferUnlockBaseAddress(pixelBuffer, .readOnly) }
        let width = CVPixelBufferGetWidthOfPlane(pixelBuffer, 0)
        let height = CVPixelBufferGetHeightOfPlane(pixelBuffer, 0)
        let stride = CVPixelBufferGetBytesPerRowOfPlane(pixelBuffer, 0)
        guard width > 34, let base = CVPixelBufferGetBaseAddressOfPlane(pixelBuffer, 0) else { return nil }
        let row = base.advanced(by: (height / 2) * stride).assumingMemoryBound(to: UInt8.self)
        func bit(_ i: Int) -> Bool { row[Int((Double(i) + 0.5) * Double(width) / 34)] > 128 }
        guard bit(0), !bit(33) else { return nil }
        var value: UInt32 = 0
        for i in 1...32 { value = (value << 1) | (bit(i) ? 1 : 0) }
        let ts24 = Int(value >> 8)
        let expected = (((ts24 & 0xff) + 3 * ((ts24 >> 8) & 0xff) + 7 * (ts24 >> 16)) & 0xff) ^ 0x5a
        guard Int(value & 0xff) == expected else { return nil }
        let wrap = Double(0x1000000)
        var ms = now - now.truncatingRemainder(dividingBy: wrap) + Double(ts24)
        if ms > now + 1000 { ms -= wrap }
        return ms
    }
}
