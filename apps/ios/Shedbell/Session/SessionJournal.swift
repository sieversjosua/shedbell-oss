import Foundation
import Network
import UIKit

/// How one session ran on this iPhone: how fast it opened, how long the shed's answers took, and
/// when nothing arrived. Times and counts only, never what was shown, typed or copied. It goes to
/// the shed the session was on, into its log, so its owner can see what stalls on the road.
@MainActor
final class SessionJournal {
    struct Report: Codable, Equatable {
        var t = "session"
        var request: String
        /// When it began (epoch ms), and how long it took (s).
        var at: Int
        var seconds = 0
        var app: String
        var networks: [String] = []
        /// ms from opening to each step, of the first attempt only.
        var opening: [String: Int] = [:]
        /// From a click or key to the first picture that changed, ms.
        var answers = 0
        var answerMedian: Int?
        var answerP95: Int?
        var answerMax: Int?
        /// Spells without anything from the shed.
        var quiet = 0
        var quietMs = 0
        var quietLongestMs = 0
        /// Why the connection was lost, each time.
        var lost: [String] = []
    }

    private(set) var report: Report
    private let shed: any ShedService
    private let began = ContinuousClock.now
    private var answers: [Double] = []
    private var quietSince: ContinuousClock.Instant?
    private let path = NWPathMonitor()
    private static let mostLosses = 20

    init(shed: any ShedService, requestID: String) {
        self.shed = shed
        report = Report(
            request: requestID, at: Int(WallClock.nowMs()),
            app: Bundle.main.object(forInfoDictionaryKey: "CFBundleVersion") as? String ?? "?")
        path.pathUpdateHandler = { [weak self] path in
            let network = path.usesInterfaceType(.wifi) ? "wifi" : path.usesInterfaceType(.cellular) ? "cellular" : "other"
            DispatchQueue.main.async { MainActor.assumeIsolated { self?.on(network) } }
        }
        path.start(queue: .global(qos: .utility))
    }

    deinit { path.cancel() }

    private func on(_ network: String) {
        if report.networks.last != network, report.networks.count < Self.mostLosses { report.networks.append(network) }
    }

    func step(_ name: String, after ms: Int) {
        if report.lost.isEmpty, report.opening[name] == nil { report.opening[name] = ms }
    }

    func answered(_ ms: [Double]) { answers += ms }

    func quiet(_ isQuiet: Bool) {
        if isQuiet {
            quietSince = quietSince ?? .now
        } else if let since = quietSince {
            let ms = (ContinuousClock.now - since).milliseconds
            quietSince = nil
            report.quiet += 1
            report.quietMs += ms
            report.quietLongestMs = max(report.quietLongestMs, ms)
        }
    }

    func lost(_ why: String) {
        quiet(false)
        if report.lost.count < Self.mostLosses { report.lost.append(why) }
    }

    /// The session is over. A report that doesn't get through waits for the next session.
    func finish() {
        quiet(false)
        path.cancel()
        report.seconds = Int((ContinuousClock.now - began) / .seconds(1))
        let sorted = answers.sorted()
        report.answers = sorted.count
        if !sorted.isEmpty {
            report.answerMedian = Int(sorted[sorted.count / 2])
            report.answerP95 = Int(sorted[min(sorted.count - 1, sorted.count * 95 / 100)])
            report.answerMax = Int(sorted[sorted.count - 1])
        }
        Outbox.add(report, for: shed.id)
        Self.sendWaiting(to: shed)
    }

    /// Sends what is waiting for this shed, in the background time iOS gives a closing app.
    static func sendWaiting(to shed: any ShedService) {
        let waiting = Outbox.take(for: shed.id)
        guard !waiting.isEmpty else { return }
        let background = UIApplication.shared.beginBackgroundTask()
        Task {
            for (index, report) in waiting.enumerated() {
                do {
                    try await shed.report(requestID: report.request, json: try JSONEncoder().encode(report))
                } catch {
                    waiting[index...].forEach { Outbox.add($0, for: shed.id) }
                    break
                }
            }
            UIApplication.shared.endBackgroundTask(background)
        }
    }

    enum Outbox {
        static let most = 20
        private static func key(_ shed: String) -> String { "journal-\(shed)" }

        static func add(_ report: Report, for shed: String) {
            save(Array((load(shed) + [report]).suffix(most)), for: shed)
        }

        static func take(for shed: String) -> [Report] {
            defer { UserDefaults.standard.removeObject(forKey: key(shed)) }
            return load(shed)
        }

        private static func load(_ shed: String) -> [Report] {
            UserDefaults.standard.data(forKey: key(shed)).flatMap { try? JSONDecoder().decode([Report].self, from: $0) } ?? []
        }

        private static func save(_ reports: [Report], for shed: String) {
            UserDefaults.standard.set(try? JSONEncoder().encode(reports), forKey: key(shed))
        }
    }
}
