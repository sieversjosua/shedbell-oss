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
                    Section {
                        DemoBanner { model.leaveDemo() }
                    }
                }
                if allFailed {
                    Section { unreachable }
                } else if !problemLines.isEmpty {
                    // A shed that can't be reached never hides the others' requests.
                    Section {
                        ForEach(problemLines, id: \.self) { message in
                            Label {
                                Text(message)
                                    .font(.footnote)
                                    .foregroundStyle(.secondary)
                            } icon: {
                                Image(systemName: "exclamationmark.triangle.fill")
                                    .foregroundStyle(.orange)
                            }
                        }
                    }
                }
                if !inbox.requests.isEmpty {
                    Section {
                        ForEach(inbox.requests) { item in
                            Button {
                                model.openSession(item)
                            } label: {
                                RequestRow(request: item.request, shedName: inbox.showsShedNames ? item.shedName : nil)
                            }
                        }
                    } header: {
                        Text(inbox.requests.count == 1 ? "Needs You" : "Needs You · \(inbox.requests.count)")
                    }
                } else if !inbox.hasLoaded {
                    // Inline like the quiet line it turns into, so the machines below stay in reach.
                    Section {
                        ProgressView()
                            .frame(maxWidth: .infinity)
                    }
                } else if !allFailed {
                    Section { quiet }
                }
                if model.demo == nil, !sheds.isEmpty {
                    Section {
                        ForEach(sheds, id: \.id) { shed in
                            MachineRow(
                                name: shed.displayName,
                                reachability: inbox.reachability[shed.id],
                                isConnecting: model.connecting == shed.id
                            ) { model.connect(to: shed) }
                        }
                    } header: {
                        Text(sheds.count == 1 ? "Your Mac" : "Machines")
                    }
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
            .listStyle(.insetGrouped)
            .animation(.default, value: inbox.requests.map(\.id))
            .animation(.default, value: inbox.history.map(\.id))
            .refreshable { await inbox.refresh(sheds: sheds) }
            .navigationTitle("Shedbell")
            .toolbar {
                ToolbarItem(placement: .topBarTrailing) {
                    Button { showSettings = true } label: { Image(systemName: "gearshape") }
                        .accessibilityLabel("Settings")
                }
            }
            .sheet(isPresented: $showSettings) {
                // Passed on explicitly: on a Mac, presented views don't inherit them.
                SettingsView()
                    .environmentObject(model)
                    .environmentObject(model.push)
                    .environmentObject(model.store)
                    .environmentObject(inbox)
            }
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
            Group {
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
            // On a Mac ("Designed for iPhone") the cover doesn't inherit environment objects;
            // SessionView crashed reading `model` there.
            .environmentObject(model)
            .environmentObject(inbox)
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
            "Couldn't connect",
            isPresented: Binding(get: { model.connectError != nil }, set: { if !$0 { model.connectError = nil } })
        ) {
            Button("OK", role: .cancel) {}
        } message: {
            Text(model.connectError ?? "")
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

    /// Every shed failed: why, in place of the requests. The machines stay listed below.
    private var unreachable: some View {
        ContentUnavailableView {
            Label(sheds.count == 1 ? "Can't reach your shed" : "Can't reach your sheds", systemImage: "wifi.slash")
        } description: {
            Text(problemLines.joined(separator: "\n\n"))
        } actions: {
            Button("Try Again") { Task { await inbox.refresh(sheds: sheds) } }
                .buttonStyle(.bordered)
        }
    }

    /// Nothing pending: a calm card where requests would be, with the machines still in reach below.
    private var quiet: some View {
        ContentUnavailableView {
            Label("All quiet in the shed", systemImage: "bell.and.waves.left.and.right")
        } description: {
            Text("No agent needs you right now. Shedbell will ring when one does.")
        }
        .symbolRenderingMode(.hierarchical)
        .padding(.vertical, -8)
        .accessibilityElement(children: .combine)
    }
}
