import AppKit
import Combine
import Foundation
import OSLog
import SystemConfiguration
import UserNotifications

/// The other machines on the tailnet that run Shedbell. Found through Tailscale (no pairing: the
/// tailnet API only answers its owner, and this Mac is signed in as the owner), their requests
/// merged into one inbox, and each new request announced as a notification.
@MainActor
final class Machines: NSObject, ObservableObject {
    /// Other machines that answered on Shedbell's tailnet port, by name.
    @Published private(set) var sheds: [ShedClient] = []
    /// A remote session being started, by shed id.
    @Published private(set) var connecting: Set<String> = []
    @Published var connectError: String?
    let inbox = InboxModel()

    private var discovery: Task<Void, Never>?
    private var polling: Task<Void, Never>?
    private var watch: AnyCancellable?
    /// Requests already seen (and so not announced again); nil until the first load.
    private var announced: Set<RequestKey>?
    /// Hosts that didn't answer on Shedbell's port, tried again only now and then.
    private var notSheds = ProbeBackoff(retryAfter: 10 * 60)

    private var forward: AnyCancellable?
    private let log = Logger(subsystem: "com.shedbell.mac", category: "machines")

    private static let rediscoverEvery: Duration = .seconds(45)

    override init() {
        super.init()
        // The menu observes this object; the inbox's changes are its changes.
        forward = inbox.objectWillChange.sink { [weak self] _ in self?.objectWillChange.send() }
    }

    /// The Mac viewer opens streams. 1Password approvals require the iPhone's extension.
    private static func canOpen(_ item: ShedRequest) -> Bool {
        !item.request.isRemote && item.request.status == .pending && !item.request.id.hasPrefix("r_op")
    }

    var waiting: [ShedRequest] {
        inbox.requests.filter { Self.canOpen($0) }
    }

    func start() {
        guard discovery == nil else { return }
        UNUserNotificationCenter.current().delegate = self
        UNUserNotificationCenter.current().requestAuthorization(options: [.alert, .sound]) { _, _ in }
        watch = inbox.$requests.sink { [weak self] requests in
            MainActor.assumeIsolated { self?.announce(requests.filter { Self.canOpen($0) }) }
        }
        discovery = Task { [weak self] in
            while !Task.isCancelled {
                await self?.discover()
                try? await Task.sleep(for: Self.rediscoverEvery)
            }
        }
    }

    func stop() {
        discovery?.cancel()
        polling?.cancel()
        discovery = nil
        polling = nil
    }

    func shed(id: String) -> ShedClient? {
        sheds.first { $0.id == id }
    }

    /// Requests on `shed`, pending, newest first.
    func requests(on shed: ShedClient) -> [ShedRequest] {
        waiting.filter { $0.shedID == shed.id }
    }

    func reachability(of shed: ShedClient) -> InboxModel.Reachability? {
        inbox.reachability[shed.id]
    }

    // MARK: - Opening sessions

    func open(_ item: ShedRequest) {
        guard let shed = shed(id: item.shedID) else { return }
        SessionWindows.shared.open(shed: shed, request: item.request)
    }

    /// Starts a remote session on `shed`'s whole screen and opens it.
    func connect(to shed: ShedClient) {
        guard !connecting.contains(shed.id) else { return }
        connecting.insert(shed.id)
        Task {
            defer { connecting.remove(shed.id) }
            do {
                let request = try await shed.startRemote(device: Self.computerName)
                SessionWindows.shared.open(shed: shed, request: request)
            } catch {
                connectError = "\(shed.displayName): \(error.localizedDescription)"
                NSApp.activate(ignoringOtherApps: true)
            }
        }
    }

    /// This Mac's name as Sharing settings show it. Read from the configuration store:
    /// `Host.current().localizedName` can block the main thread for seconds on name lookups.
    private static var computerName: String {
        (SCDynamicStoreCopyComputerName(nil, nil) as String?).flatMap { $0.isEmpty ? nil : $0 } ?? "Mac"
    }

    // MARK: - Discovery

    private func discover() async {
        guard let peers = await Tailnet.ownPeers() else {
            log.notice("discovery: Tailscale status unavailable")
            return
        }
        var found: [ShedClient] = []
        let now = Date()
        let probed = peers.filter { notSheds.isDue($0.host, now: now) }
        await withTaskGroup(of: ShedClient?.self) { group in
            for peer in probed {
                let known = sheds.contains { $0.host == peer.host }
                group.addTask {
                    let client = ShedClient(host: peer.host, displayName: peer.name)
                    // Known sheds stay listed while offline; the inbox shows them as unreachable.
                    if known { return client }
                    return (try? await client.serverTime()) != nil ? client : nil
                }
            }
            for await client in group {
                if let client { found.append(client) }
            }
        }
        notSheds.record(probed: probed.map(\.host), answered: Set(found.map(\.host)), now: now)
        log.notice("discovery: \(peers.count) peers, \(found.count) run Shedbell: \(found.map(\.host).joined(separator: ", "), privacy: .public)")
        found.sort { $0.displayName.localizedStandardCompare($1.displayName) == .orderedAscending }
        guard found.map(\.host) != sheds.map(\.host) || found.map(\.displayName) != sheds.map(\.displayName) else {
            return
        }
        sheds = found
        polling?.cancel()
        let services: [any ShedService] = found
        polling = Task { [inbox] in await inbox.poll(sheds: services) }
    }

    // MARK: - Notifications

    private func announce(_ requests: [ShedRequest]) {
        let keys = Set(requests.map(\.id))
        guard var announced else {
            // The first load only sets the baseline: no burst of old requests at launch.
            if inbox.hasLoaded {
                self.announced = keys
                clearHandled()
            }
            return
        }
        for item in requests where !announced.contains(item.id) {
            let content = UNMutableNotificationContent()
            content.title = item.shedName
            content.body = item.request.reason
            if let context = item.request.context { content.subtitle = context }
            content.sound = .default
            content.userInfo = ["shed": item.shedID, "request": item.request.id]
            let id = "\(item.shedID)/\(item.request.id)"
            UNUserNotificationCenter.current().add(UNNotificationRequest(identifier: id, content: content, trigger: nil))
        }
        announced = keys
        self.announced = announced
        clearHandled()
    }

    /// Handled requests leave the notification center too, also those announced before this app was
    /// restarted. A machine that hasn't answered may still be waiting: its notifications stay.
    private func clearHandled() {
        Task {
            let center = UNUserNotificationCenter.current()
            let delivered = await center.deliveredNotifications().map { notification in
                let info = notification.request.content.userInfo
                return (id: notification.request.identifier, shed: info["shed"] as? String, request: info["request"] as? String)
            }
            let gone = delivered.filter { item in
                guard let shed = item.shed, let request = item.request else { return false }
                return inbox.reachability[shed] == .reachable
                    && announced?.contains(RequestKey(shed: shed, request: request)) == false
            }
            if !gone.isEmpty { center.removeDeliveredNotifications(withIdentifiers: gone.map(\.id)) }
        }
    }
}

extension Machines: UNUserNotificationCenterDelegate {
    nonisolated func userNotificationCenter(
        _ center: UNUserNotificationCenter, willPresent notification: UNNotification
    ) async -> UNNotificationPresentationOptions {
        [.banner, .list, .sound]
    }

    nonisolated func userNotificationCenter(
        _ center: UNUserNotificationCenter, didReceive response: UNNotificationResponse
    ) async {
        let info = response.notification.request.content.userInfo
        guard let shedID = info["shed"] as? String, let requestID = info["request"] as? String else { return }
        await MainActor.run {
            guard let shed = self.shed(id: shedID) else { return }
            if let item = inbox.requests.first(where: { $0.shedID == shedID && $0.request.id == requestID }) {
                SessionWindows.shared.open(shed: shed, request: item.request)
            } else {
                Task {
                    if let request = try? await shed.request(id: requestID) {
                        SessionWindows.shared.open(shed: shed, request: request)
                    }
                }
            }
        }
    }
}

/// Peers that didn't answer on Shedbell's port: discovery skips them for `retryAfter`, so a tailnet
/// full of phones and servers isn't probed every round.
struct ProbeBackoff {
    let retryAfter: TimeInterval
    private(set) var failed: [String: Date] = [:]

    init(retryAfter: TimeInterval) {
        self.retryAfter = retryAfter
    }

    func isDue(_ host: String, now: Date) -> Bool {
        failed[host].map { now.timeIntervalSince($0) >= retryAfter } ?? true
    }

    /// One round's outcome. Only peers that were probed and didn't answer start a new wait; skipped
    /// ones keep theirs, or they'd never come due again.
    mutating func record(probed: [String], answered: Set<String>, now: Date) {
        for host in probed {
            failed[host] = answered.contains(host) ? nil : now
        }
    }
}

/// This Mac's view of the tailnet, through the Tailscale CLI.
enum Tailnet {
    struct Peer: Sendable {
        /// MagicDNS name, e.g. `shed.tail1234.ts.net`.
        let host: String
        let name: String
    }

    private static let candidates = [
        "/Applications/Tailscale.app/Contents/MacOS/Tailscale",
        "/usr/local/bin/tailscale",
        "/opt/homebrew/bin/tailscale",
    ]

    /// Online machines signed in as this Mac's owner, this Mac excluded; nil when Tailscale
    /// can't say (not installed, down, logged out).
    static func ownPeers() async -> [Peer]? {
        guard let cli = candidates.first(where: { FileManager.default.isExecutableFile(atPath: $0) }) else {
            return nil
        }
        return await Task.detached { () -> [Peer]? in
            guard let data = run(cli, ["status", "--json"]),
                  let status = try? JSONSerialization.jsonObject(with: data) as? [String: Any],
                  status["BackendState"] as? String == "Running",
                  let me = status["Self"] as? [String: Any]
            else { return nil }
            let owner = me["UserID"] as? Int
            let peers = (status["Peer"] as? [String: [String: Any]]) ?? [:]
            return peers.values.compactMap { peer -> Peer? in
                guard peer["UserID"] as? Int == owner, peer["Online"] as? Bool != false,
                      let dns = peer["DNSName"] as? String, !dns.isEmpty
                else { return nil }
                let host = dns.hasSuffix(".") ? String(dns.dropLast()) : dns
                let name = (peer["HostName"] as? String).flatMap { $0.isEmpty ? nil : $0 }
                    ?? String(host.prefix { $0 != "." })
                return Peer(host: host, name: name)
            }
        }.value
    }

    /// Tailscale.app's binary acts as the CLI only with a terminal or this variable set.
    private static func run(_ cli: String, _ args: [String]) -> Data? {
        let process = Process()
        process.executableURL = URL(fileURLWithPath: cli)
        process.arguments = args
        var environment = ProcessInfo.processInfo.environment
        environment["TAILSCALE_BE_CLI"] = "1"
        process.environment = environment
        let out = Pipe()
        process.standardOutput = out
        process.standardError = FileHandle.nullDevice
        process.standardInput = FileHandle.nullDevice
        do { try process.run() } catch { return nil }
        // The CLI can hang (e.g. while Tailscale starts); don't wait forever.
        let deadline = DispatchTime.now() + 5
        DispatchQueue.global().asyncAfter(deadline: deadline) { if process.isRunning { process.terminate() } }
        let data = out.fileHandleForReading.readDataToEndOfFile()
        process.waitUntilExit()
        return process.terminationStatus == 0 ? data : nil
    }
}
