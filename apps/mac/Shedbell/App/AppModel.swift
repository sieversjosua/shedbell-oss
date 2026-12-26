import AppKit
import ServiceManagement
import SwiftUI

/// Everything the menu and the setup window show, refreshed by polling the daemon. Every published
/// change makes SwiftUI work through the menu-bar item and both windows again, open or not, so a poll
/// publishes only what changed. Views must not look things up themselves: they'd miss changes.
@MainActor
final class AppModel: ObservableObject {
    @Published private(set) var status: ShedStatus?
    @Published private(set) var daemonReachable = false
    @Published private(set) var pending: [LocalRequest] = []
    @Published private(set) var pairing: Pairing?
    @Published private(set) var tailscale = TailscaleState.current(from: nil)
    @Published private(set) var screenRecording = Permissions.screenRecording
    @Published private(set) var accessibility = Permissions.accessibility
    @Published private(set) var agents: [AgentKind: AgentStatus] = [:]
    @Published private(set) var t3Installed = AgentConnector.t3Installed()
    @Published private(set) var agentBusy: AgentKind?
    @Published var agentError: String?
    @Published private(set) var launchAtLogin = SMAppService.mainApp.status == .enabled
    /// For request ages; advances only while a request waits.
    @Published private(set) var now = Date()
    /// Faster polling while a window is open so permission flips show up within a second.
    var attentive: Bool { Windows.shared.isAnyOpen }

    let supervisor = DaemonSupervisor()
    let connector = AgentConnector()
    private let api: LocalAPI
    private var poller: Task<Void, Never>?
    /// The poller's wait until its next poll.
    private var pause: Task<Void, Never>?
    private var checkingPermissions = false
    /// When the daemon last answered; a running daemon that stays silent gets restarted.
    private var lastAnswer = Date()

    init(api: LocalAPI = LocalAPI()) {
        self.api = api
    }

    /// Setup is complete when the Mac is reachable, allowed to capture and type, and paired.
    var isReady: Bool {
        daemonReachable && tailscale.isReady && screenRecording && accessibility
    }

    var needsSetup: Bool {
        !isReady || (status?.push.devices ?? 0) == 0 || !AgentKind.allCases.contains { agents[$0]?.isConnected ?? false }
    }

    func start() {
        supervisor.start()
        refreshAgents()
        poller = Task { [weak self] in
            while !Task.isCancelled {
                await self?.poll()
                let interval: Duration = self?.attentive == true ? .seconds(1) : .seconds(2)
                let pause = Task { _ = try? await Task.sleep(for: interval) }
                self?.pause = pause
                await pause.value
            }
        }
    }

    /// A window is about to show: bring it up to date now instead of at the next idle poll.
    func windowWillOpen() {
        refreshAgents()
        pause?.cancel()
    }

    func stop() {
        poller?.cancel()
        pause?.cancel()
        supervisor.stop()
    }

    private static let unresponsiveLimit: TimeInterval = 30

    func poll() async {
        let answer = try? await api.status()
        if let answer { update(\.status, answer) }
        update(\.daemonReachable, answer != nil)
        update(\.tailscale, TailscaleState.current(from: status?.tailscale))
        update(\.screenRecording, status?.permissions.screenRecording ?? Permissions.screenRecording)
        update(\.accessibility, status?.permissions.accessibility ?? Permissions.accessibility)
        if let fresh = answer {
            lastAnswer = Date()
            update(\.pending, fresh.pending == 0 ? [] : ((try? await api.pendingRequests()) ?? pending))
            if fresh.tailscale.ok {
                if pairing == nil || attentive { update(\.pairing, try? await api.pairing()) }
            } else {
                update(\.pairing, nil)
            }
            restartDaemonIfNewlyGranted(daemonSees: fresh.permissions)
        } else {
            // Up but not answering (it once hung on a stuck `tailscale` call): start it over.
            if Date().timeIntervalSince(lastAnswer) > Self.unresponsiveLimit {
                lastAnswer = Date()
                supervisor.restart()
            }
        }
        if !pending.isEmpty || !AppDelegate.machines.waiting.isEmpty { now = Date() }
        if attentive { refreshAgents() }
    }

    /// Assigning a published property announces a change even if the value is the same.
    private func update<Value: Equatable>(_ property: ReferenceWritableKeyPath<AppModel, Value>, _ value: Value) {
        if self[keyPath: property] != value { self[keyPath: property] = value }
    }

    /// A process keeps the Screen Recording and Accessibility answers it got at launch, so neither
    /// the running daemon nor this app sees a fresh grant. A short-lived `shedbell permissions`
    /// process does; once it reports something the daemon lacks, the daemon is relaunched.
    private func restartDaemonIfNewlyGranted(daemonSees: ShedStatus.Permissions) {
        guard !(daemonSees.screenRecording && daemonSees.accessibility), !checkingPermissions else { return }
        checkingPermissions = true
        Task {
            if let fresh = await Self.freshPermissions(),
               (fresh.screenRecording && !daemonSees.screenRecording) || (fresh.accessibility && !daemonSees.accessibility) {
                supervisor.restart()
            }
            checkingPermissions = false
        }
    }

    private nonisolated static func freshPermissions() async -> ShedStatus.Permissions? {
        await Task.detached {
            let process = Process()
            process.executableURL = DaemonSupervisor.executable
            process.arguments = ["permissions"]
            let output = Pipe()
            process.standardOutput = output
            do { try process.run() } catch { return nil }
            let data = output.fileHandleForReading.readDataToEndOfFile()
            process.waitUntilExit()
            let decoder = JSONDecoder()
            decoder.keyDecodingStrategy = .convertFromSnakeCase
            return try? decoder.decode(ShedStatus.Permissions.self, from: data)
        }.value
    }

    func refreshAgents() {
        update(\.agents, Dictionary(uniqueKeysWithValues: AgentKind.allCases.map { ($0, connector.status(of: $0)) }))
        update(\.t3Installed, AgentConnector.t3Installed())
    }

    func connect(_ kind: AgentKind) {
        guard agentBusy == nil else { return }
        agentBusy = kind
        agentError = nil
        Task {
            do {
                try await connector.connect(kind)
            } catch {
                agentError = error.localizedDescription
            }
            refreshAgents()
            agentBusy = nil
        }
    }

    func cancel(_ request: LocalRequest) {
        Task {
            try? await api.cancel(request.id)
            await poll()
        }
    }

    /// "Stay reachable while agents work": a line in ~/.shedbell/flags that the daemon reads.
    var stayAwakeWhileAgents: Bool { status?.stayAwake?.whileAgents ?? Flags.read("stay_awake_while_agents") }

    func setStayAwakeWhileAgents(_ enabled: Bool) {
        objectWillChange.send() // Until the daemon first answers, the flag itself is shown.
        Flags.write("stay_awake_while_agents", enabled)
        Task { await poll() }
    }

    func setLaunchAtLogin(_ enabled: Bool) {
        do {
            if enabled { try SMAppService.mainApp.register() } else { try SMAppService.mainApp.unregister() }
        } catch {
            NSLog("launch at login: \(error.localizedDescription)")
        }
        launchAtLogin = SMAppService.mainApp.status == .enabled
    }

    func age(of request: LocalRequest) -> String {
        let seconds = max(0, Int(now.timeIntervalSince(request.created)))
        switch seconds {
        case ..<60: return "just now"
        case ..<3600: return "\(seconds / 60) min"
        case ..<86400: return "\(seconds / 3600) h"
        default: return "\(seconds / 86400) d"
        }
    }
}

/// `~/.shedbell/flags`: `name=1` lines shared with the daemon. Other lines are kept as they are.
enum Flags {
    static let file = DaemonSupervisor.configDirectory.appending(path: "flags")

    static func read(_ name: String) -> Bool {
        lines().contains { $0.trimmingCharacters(in: .whitespaces) == "\(name)=1" }
    }

    static func write(_ name: String, _ on: Bool) {
        var kept = lines().filter { !$0.hasPrefix("\(name)=") && !$0.isEmpty }
        if on { kept.append("\(name)=1") }
        try? FileManager.default.createDirectory(at: DaemonSupervisor.configDirectory, withIntermediateDirectories: true)
        try? (kept.joined(separator: "\n") + "\n").write(to: file, atomically: true, encoding: .utf8)
    }

    private static func lines() -> [String] {
        ((try? String(contentsOf: file, encoding: .utf8)) ?? "").components(separatedBy: "\n")
    }
}
