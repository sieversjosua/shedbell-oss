import SwiftUI

struct InboxView: View {
    /// The paired sheds, or the demo.
    let sheds: [any ShedService]

    @EnvironmentObject private var model: AppModel
    @EnvironmentObject private var inbox: InboxModel
    @Environment(\.scenePhase) private var scenePhase
    @State private var showSettings = false

    private struct PollKey: Equatable {
        let sheds: [String]
        let active: Bool
    }

    var body: some View {
        NavigationStack {
            List {
                if model.demo != nil {
                    DemoBanner { model.leaveDemo() }
                        .listRowSeparator(.hidden)
                }
                if !allFailed {
                    // A shed that can't be reached never hides the others' requests.
                    ForEach(problemLines, id: \.self) { message in
                        Label(message, systemImage: "exclamationmark.triangle")
                            .font(.footnote)
                            .foregroundStyle(.secondary)
                            .listRowSeparator(.hidden)
                    }
                }
                ForEach(inbox.requests) { item in
                    Button {
                        model.openSession(item)
                    } label: {
                        RequestRow(request: item.request, shedName: inbox.showsShedNames ? item.shedName : nil)
                    }
                    .buttonStyle(.plain)
                }
                if inbox.requests.isEmpty, !inbox.history.isEmpty, inbox.problems.count < sheds.count {
                    Label("No agent needs you right now.", systemImage: "bell")
                        .font(.subheadline)
                        .foregroundStyle(.secondary)
                        .listRowSeparator(.hidden)
                        .padding(.vertical, 8)
                }
                if !inbox.history.isEmpty {
                    Section {
                        ForEach(inbox.history) { item in
                            HistoryRow(request: item.request, shedName: inbox.showsShedNames ? item.shedName : nil)
                        }
                    } header: {
                        Text("Recent")
                    }
                }
            }
            .listStyle(.plain)
            .animation(.default, value: inbox.requests.map(\.id))
            .animation(.default, value: inbox.history.map(\.id))
            .overlay { emptyState }
            .refreshable { await inbox.refresh(sheds: sheds) }
            .navigationTitle("Shedbell")
            .toolbar {
                ToolbarItem(placement: .topBarTrailing) {
                    Button { showSettings = true } label: { Image(systemName: "gearshape") }
                        .accessibilityLabel("Settings")
                }
            }
            .sheet(isPresented: $showSettings) { SettingsView() }
        }
        // Watch each shed while the inbox is on screen and the app is active. Re-keying
        // on activation also refreshes immediately when returning to the app.
        .task(id: PollKey(sheds: sheds.map(\.id), active: scenePhase == .active && model.activeSession == nil)) {
            inbox.use(sheds)
            guard scenePhase == .active, model.activeSession == nil else { return }
            await inbox.poll(sheds: sheds)
        }
        #if DEBUG
        // Simulator screenshots: `-openSettings YES` opens Settings right away.
        .onAppear { if UserDefaults.standard.bool(forKey: "openSettings") { showSettings = true } }
        #endif
        .fullScreenCover(item: $model.activeSession) { route in
            if let shed = route.shed {
                if route.id.hasPrefix("r_op") {
                    ApprovalView(requestID: route.id, shed: shed)
                        .id(RequestKey(shed: shed.id, request: route.id))
                } else {
                    SessionView(route: route, shed: shed)
                }
            } else {
                SessionLocatorView(route: route)
            }
        }
        .safeAreaInset(edge: .bottom) {
            if let finish = model.pendingFinish {
                UndoBar(finish: finish) { model.undoFinish() }
                    .transition(.move(edge: .bottom).combined(with: .opacity))
            }
        }
        .animation(.spring(duration: 0.3), value: model.pendingFinish)
        // iOS may suspend us before the undo window ends; don't leave the agent waiting.
        .onChange(of: scenePhase) { _, phase in
            if phase == .background { model.commitFinish() }
        }
        .alert(
            "Not delivered",
            isPresented: Binding(get: { model.finishError != nil }, set: { if !$0 { model.finishError = nil } })
        ) {
            Button("OK", role: .cancel) {}
        } message: {
            Text(model.finishError ?? "")
        }
    }

    /// Every shed failed and nothing is listed: the empty state says why instead.
    private var allFailed: Bool {
        inbox.requests.isEmpty && inbox.history.isEmpty && !inbox.problems.isEmpty
            && inbox.problems.count == sheds.count
    }

    /// One line per failing shed; a Tailscale problem on this iPhone is said once.
    private var problemLines: [String] {
        var seen = Set<String>()
        return inbox.problems.map(\.message).filter { seen.insert($0).inserted }
    }

    @ViewBuilder
    private var emptyState: some View {
        if inbox.requests.isEmpty, inbox.history.isEmpty {
            if !inbox.hasLoaded {
                ProgressView()
            } else if allFailed {
                ContentUnavailableView {
                    Label(sheds.count == 1 ? "Can't reach your shed" : "Can't reach your sheds", systemImage: "wifi.slash")
                } description: {
                    Text(problemLines.joined(separator: "\n\n"))
                } actions: {
                    Button("Try Again") { Task { await inbox.refresh(sheds: sheds) } }
                        .buttonStyle(.bordered)
                }
            } else {
                ContentUnavailableView {
                    Label("All quiet in the shed", systemImage: "bell")
                } description: {
                    Text("No agent needs you right now.\nShedbell will ring when one does.")
                }
            }
        }
    }
}
