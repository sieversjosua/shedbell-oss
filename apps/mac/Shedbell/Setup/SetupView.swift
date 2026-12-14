import SwiftUI

/// First-run setup, also reachable from the menu. Every row reflects live status; nothing has to
/// be restarted by hand.
struct SetupView: View {
    @EnvironmentObject private var model: AppModel

    var body: some View {
        VStack(spacing: 0) {
            header
            Form {
                Section("This Mac") {
                    tailscaleRow
                    screenRecordingRow
                    accessibilityRow
                }
                Section("Your iPhone") {
                    pairingRow
                }
                Section {
                    // Above the rows: below them these would sit under the fold, out of sight.
                    if !model.connector.isInstalledInApplications {
                        Label("Move Shedbell to the Applications folder before connecting agents, so the path they store stays valid.", systemImage: "exclamationmark.triangle")
                            .font(.callout)
                            .foregroundStyle(.secondary)
                    }
                    if let error = model.agentError {
                        Text(error).font(.callout).foregroundStyle(.red)
                    }
                    ForEach(AgentKind.allCases) { agentRow($0) }
                } header: {
                    Text("Agents")
                } footer: {
                    Text("Gives agents the request_human tool: they ring you when a login, a code, or a dialog blocks them.")
                }
            }
            .formStyle(.grouped)
            .scrollContentBackground(.hidden)
            footer
        }
        .frame(width: 600, height: 800)
        .background(.background)
        .onAppear { model.windowAppeared(); model.refreshAgents() }
        .onDisappear { model.windowDisappeared() }
    }

    // MARK: Chrome

    private var header: some View {
        HStack(spacing: 14) {
            Image(nsImage: NSApp.applicationIconImage)
                .resizable()
                .frame(width: 52, height: 52)
                .accessibilityHidden(true)
            VStack(alignment: .leading, spacing: 2) {
                Text("Shedbell").font(.title2.weight(.semibold))
                Text("Ring your phone when an agent on this Mac needs you.")
                    .font(.callout)
                    .foregroundStyle(.secondary)
            }
            Spacer()
            StatusPill(ready: model.isReady, reachable: model.daemonReachable)
        }
        .padding(.top, 38)
        .padding(.horizontal, 28)
        .padding(.bottom, 8)
    }

    private var footer: some View {
        HStack(alignment: .top, spacing: 20) {
            VStack(alignment: .leading, spacing: 6) {
                Toggle("Launch at login", isOn: Binding(get: { model.launchAtLogin }, set: { model.setLaunchAtLogin($0) }))
                    .toggleStyle(.checkbox)
                Toggle(isOn: Binding(get: { model.stayAwakeWhileAgents }, set: { model.setStayAwakeWhileAgents($0) })) {
                    VStack(alignment: .leading, spacing: 1) {
                        Text("Stay reachable while agents work")
                        Text("Keeps the display awake, so this Mac doesn't lock before an agent needs you.")
                            .font(.caption)
                            .foregroundStyle(.secondary)
                    }
                }
                .toggleStyle(.checkbox)
            }
            Spacer()
            Button("Done") { closeWindow() }
                .keyboardShortcut(.defaultAction)
        }
        .padding(.horizontal, 28)
        .padding(.vertical, 16)
        .background(.bar)
        .overlay(alignment: .top) { Divider() }
    }

    // MARK: Rows

    private var tailscaleRow: some View {
        let state = model.tailscale
        return StepRow(
            title: "Tailscale",
            detail: {
                switch state {
                case .notInstalled: "Not installed. Shedbell talks to your iPhone over your tailnet."
                case .notRunning: "Not running. Open Tailscale and connect."
                case .needsLogin: "Open Tailscale and log in; use the same account on your iPhone."
                case let .connecting(reason): reason
                case let .ready(host, owner): "\(host) · \(owner)"
                }
            }(),
            state: state.isReady ? .done : (model.daemonReachable ? .todo : .pending)
        ) {
            switch state {
            case .notInstalled: Button("Get Tailscale") { TailscaleState.openApp() }
            case .notRunning, .needsLogin: Button("Open Tailscale") { TailscaleState.openApp() }
            case .connecting, .ready: EmptyView()
            }
        }
    }

    private var screenRecordingRow: some View {
        StepRow(
            title: "Screen Recording",
            detail: model.screenRecording ? "Allowed. Your iPhone can see the window an agent is stuck on." : "Needed to stream the window to your iPhone.",
            state: model.screenRecording ? .done : .todo
        ) {
            if !model.screenRecording {
                Button("Allow…") { Permissions.requestScreenRecording() }
                Button("System Settings") { Permissions.openSettings(.screenRecording) }
            }
        }
    }

    private var accessibilityRow: some View {
        StepRow(
            title: "Accessibility",
            detail: model.accessibility ? "Allowed. Shedbell can bring windows forward and type for you." : "Needed to bring the window forward and pass on your taps and typing.",
            state: model.accessibility ? .done : .todo
        ) {
            if !model.accessibility {
                Button("Allow…") { Permissions.requestAccessibility() }
                Button("System Settings") { Permissions.openSettings(.accessibility) }
            }
        }
    }

    private var pairingRow: some View {
        let devices = model.status?.push.devices ?? 0
        return StepRow(
            title: "Pair your iPhone",
            detail: devices > 0
                ? "\(devices) iPhone\(devices == 1 ? "" : "s") paired. Pushes go to \(pushDestination)."
                : "Install Shedbell on your iPhone, then scan the QR code.",
            state: devices > 0 ? .done : (model.tailscale.isReady ? .todo : .pending)
        ) {
            Button("Show QR Code…") { Windows.shared.show(.pairing) }
            .disabled(!model.tailscale.isReady)
        }
    }

    private var pushDestination: String {
        switch model.status?.push.mode {
        case "direct": return "APNs directly"
        case "off": return "nowhere (pushes are off)"
        default: return "the Shedbell relay"
        }
    }

    private func agentRow(_ kind: AgentKind) -> some View {
        let status = model.agents[kind] ?? .notConnected
        let busy = model.agentBusy == kind
        return StepRow(
            title: kind.rawValue,
            detail: agentDetail(kind, status),
            state: status.isConnected ? .done : (status == .notInstalled ? .pending : .todo)
        ) {
            switch (kind, status) {
            case (.t3, _), (_, .notInstalled), (_, .connected):
                EmptyView()
            case (_, .outdated), (_, .incomplete):
                Button(busy ? "Updating…" : "Update") { model.connect(kind) }.disabled(busy)
            default:
                Button(busy ? "Connecting…" : "Connect") { model.connect(kind) }.disabled(busy)
            }
        }
    }

    private func agentDetail(_ kind: AgentKind, _ status: AgentStatus) -> String {
        switch (kind, status) {
        case (.t3, .inherited(let from)): return "Connected through \(from.joined(separator: " and "))."
        case (.t3, _): return AgentConnector.t3Installed() ? "Uses the Claude Code and Codex connections above." : "Not installed. Would use the Claude Code and Codex connections above."
        case (_, .notInstalled): return "Not installed on this Mac."
        case (.claudeCode, .notConnected): return "Adds the shedbell MCP server, hooks that ring you when a session waits on you, and a rule in CLAUDE.md (backups are kept)."
        case (.codex, .notConnected): return "Adds [mcp_servers.shedbell] to ~/.codex/config.toml and a rule in AGENTS.md (backups are kept)."
        case (_, .outdated(let path)): return "Points at an old location: \(path)"
        case (_, .incomplete(let missing)): return "Connected. Still missing: \(missing)."
        case (_, .connected): return "Connected."
        case (_, .inherited): return "Connected."
        }
    }

    private func closeWindow() {
        NSApplication.shared.keyWindow?.close()
    }
}

/// One setup step: status glyph, title, explanation, and the action(s) that fix it.
struct StepRow<Actions: View>: View {
    enum State { case done, todo, pending }

    let title: String
    let detail: String
    let state: State
    @ViewBuilder let actions: () -> Actions

    var body: some View {
        HStack(alignment: .center, spacing: 12) {
            glyph
                .frame(width: 20)
            VStack(alignment: .leading, spacing: 2) {
                Text(title).font(.body.weight(.medium))
                Text(detail)
                    .font(.callout)
                    .foregroundStyle(.secondary)
                    .fixedSize(horizontal: false, vertical: true)
            }
            Spacer(minLength: 12)
            HStack(spacing: 8) { actions() }
                .controlSize(.regular)
        }
        .padding(.vertical, 4)
    }

    @ViewBuilder
    private var glyph: some View {
        switch state {
        case .done:
            Image(systemName: "checkmark.circle.fill")
                .foregroundStyle(.white, .green)
                .font(.title3)
        case .todo:
            Image(systemName: "exclamationmark.circle.fill")
                .foregroundStyle(.white, .orange)
                .font(.title3)
        case .pending:
            Image(systemName: "circle.dotted")
                .foregroundStyle(.tertiary)
                .font(.title3)
        }
    }
}

struct StatusPill: View {
    let ready: Bool
    let reachable: Bool

    var body: some View {
        HStack(spacing: 6) {
            Circle()
                .fill(reachable ? (ready ? Color.green : Color.orange) : Color.gray)
                .frame(width: 8, height: 8)
            Text(reachable ? (ready ? "Ready" : "Needs attention") : "Starting")
                .font(.callout.weight(.medium))
        }
        .padding(.horizontal, 10)
        .padding(.vertical, 5)
        .background(.quaternary, in: Capsule())
    }
}
