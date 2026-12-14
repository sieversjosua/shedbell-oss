import SwiftUI

/// The native menu behind the menu bar icon.
struct MenuContent: View {
    @EnvironmentObject private var model: AppModel

    var body: some View {
        Text(headline)
        if let detail {
            Text(detail)
        }
        if !model.pending.isEmpty {
            Divider()
            Text("Waiting for you")
            ForEach(model.pending) { request in
                Menu {
                    Text(describe(request))
                    if let ask = request.ask { Text("Asks: \(ask)") }
                    Divider()
                    Button("Dismiss Request") { model.cancel(request) }
                } label: {
                    Text(request.reason)
                }
            }
        }
        Divider()
        Button("Pair iPhone…") { Windows.shared.show(.pairing) }
        Button(model.needsSetup ? "Finish Setup…" : "Setup…") { Windows.shared.show(.setup) }
        Divider()
        Toggle("Launch at Login", isOn: Binding(get: { model.launchAtLogin }, set: { model.setLaunchAtLogin($0) }))
        Toggle("Stay Reachable While Agents Work", isOn: Binding(get: { model.stayAwakeWhileAgents }, set: { model.setStayAwakeWhileAgents($0) }))
        Divider()
        Button("Quit Shedbell") { NSApplication.shared.terminate(nil) }
            .keyboardShortcut("q")
    }

    private var headline: String {
        guard model.daemonReachable else { return "Shedbell: starting…" }
        if model.status?.sessionActive == true { return "Shedbell: streaming to your iPhone" }
        if !model.pending.isEmpty { return "Shedbell: \(model.pending.count) request\(model.pending.count == 1 ? "" : "s") waiting" }
        return model.isReady ? "Shedbell: ready" : "Shedbell: needs attention"
    }

    private var detail: String? {
        guard model.daemonReachable else { return nil }
        switch model.tailscale {
        case .notInstalled: return "Tailscale is not installed"
        case .notRunning: return "Tailscale is not running"
        case .needsLogin: return "Tailscale needs a login"
        case let .connecting(reason): return reason
        case let .ready(host, _):
            if !model.screenRecording { return "Screen Recording not allowed" }
            if !model.accessibility { return "Accessibility not allowed" }
            if (model.status?.push.devices ?? 0) == 0 { return "No iPhone paired yet" }
            return host
        }
    }

    private func describe(_ request: HelpRequest) -> String {
        var parts = [model.age(of: request)]
        if let agent = request.agent, !agent.isEmpty { parts.insert(agent, at: 0) }
        if let app = request.app, !app.isEmpty { parts.append(app) }
        return parts.joined(separator: " · ")
    }
}
