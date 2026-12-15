import SwiftUI

/// The native menu behind the menu bar icon.
struct MenuContent: View {
    @EnvironmentObject private var model: AppModel
    @EnvironmentObject private var machines: Machines

    var body: some View {
        Text(headline)
        if let detail {
            Text(detail)
        }
        if !machines.waiting.isEmpty {
            Divider()
            Text("Waiting on other machines")
            ForEach(machines.waiting) { item in
                Button {
                    machines.open(item)
                } label: {
                    Text(item.request.reason)
                    Text(remoteDetail(item))
                }
            }
        }
        if !machines.sheds.isEmpty {
            Divider()
            Text("Control another machine")
            ForEach(machines.sheds, id: \.id) { shed in
                Button {
                    machines.connect(to: shed)
                } label: {
                    Text(machineLabel(shed))
                }
                .disabled(machines.connecting.contains(shed.id))
            }
        }
        if !model.pending.isEmpty {
            Divider()
            Text("Waiting on this Mac")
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
        let waiting = model.pending.count + machines.waiting.count
        if waiting > 0 { return "Shedbell: \(waiting) request\(waiting == 1 ? "" : "s") waiting" }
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

    private func remoteDetail(_ item: ShedRequest) -> String {
        var parts = [item.shedName]
        if let context = item.request.context { parts.append(context) }
        if let created = item.request.createdAt {
            parts.append(created.formatted(.relative(presentation: .named)))
        }
        return parts.joined(separator: " · ")
    }

    private func machineLabel(_ shed: ShedClient) -> String {
        if machines.connecting.contains(shed.id) { return "\(shed.displayName): connecting…" }
        switch machines.reachability(of: shed) {
        case .unreachable?: return "\(shed.displayName) (unreachable)"
        default: return shed.displayName
        }
    }

    private func describe(_ request: LocalRequest) -> String {
        var parts = [model.age(of: request)]
        if let agent = request.agent, !agent.isEmpty { parts.insert(agent, at: 0) }
        if let app = request.app, !app.isEmpty { parts.append(app) }
        return parts.joined(separator: " · ")
    }
}
