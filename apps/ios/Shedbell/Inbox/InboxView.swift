import SwiftUI

/// The inbox, one thing at a time: the request that has waited longest as a big card, the others
/// queued under it, the Macs, and what was closed recently.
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
            list
                .navigationBarTitleDisplayMode(.inline)
                .toolbar { toolbar }
        }
        .overlay {
            if let finish = model.pendingFinish {
                DoneView(
                    finish: finish,
                    next: queue.first,
                    showsShedNames: inbox.showsShedNames,
                    undo: { model.undoFinish() },
                    openNext: { model.openNext($0) },
                    close: { model.commitFinish() })
                    .transition(.opacity)
            }
        }
        .animation(.easeInOut(duration: 0.25), value: model.pendingFinish)
        .sheet(isPresented: $showSettings) {
            // Passed on explicitly: on a Mac, presented views don't inherit them.
            SettingsView()
                .environmentObject(model)
                .environmentObject(model.push)
                .environmentObject(model.store)
                .environmentObject(inbox)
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
                    if ApprovalView.shows(route.id) {
                        ApprovalView(requestID: route.id, shed: shed)
                            .id(RequestKey(shed: shed.id, request: route.id))
                    } else if SudoView.shows(route.id) {
                        SudoView(requestID: route.id, shed: shed)
                            .id(RequestKey(shed: shed.id, request: route.id))
                    } else {
                        SessionView(session: model.session(for: route, shed: shed))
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
        .transaction { if model.opensDirectly { $0.disablesAnimations = true } }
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

    private var list: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 24) {
                if model.demo != nil { DemoBanner { model.leaveDemo() } }
                if allFailed {
                    unreachable
                } else if !problemLines.isEmpty {
                    // A shed that can't be reached never hides the others' requests.
                    problems
                }
                if let first = queue.first {
                    waiting(first: first)
                } else if inbox.hasLoaded, !allFailed {
                    quiet
                } else if !inbox.hasLoaded {
                    ProgressView()
                        .frame(maxWidth: .infinity, minHeight: 120)
                }
                if model.demo == nil, !sheds.isEmpty { machines }
                if !inbox.history.isEmpty { recent }
            }
            .padding(.horizontal, 20)
            .padding(.top, 8)
            .padding(.bottom, 32)
            .animation(.smooth(duration: 0.35), value: inbox.requests.map(\.id))
            .animation(.smooth(duration: 0.35), value: inbox.history.map(\.id))
        }
        .scrollIndicators(.hidden)
        .background(Theme.background.ignoresSafeArea())
        .refreshable { await inbox.refresh(sheds: sheds) }
    }

    // MARK: - Sections

    @ToolbarContentBuilder private var toolbar: some ToolbarContent {
        if #available(iOS 26, *) {
            ToolbarItem(placement: .topBarLeading) { brand }
                .sharedBackgroundVisibility(.hidden)
        } else {
            ToolbarItem(placement: .topBarLeading) { brand }
        }
        ToolbarItem(placement: .topBarTrailing) {
            Button("Settings", systemImage: "gearshape") { showSettings = true }
                .tint(.black)
        }
    }

    private var brand: some View {
        HStack(spacing: 10) {
            Image("ShedTile")
                .resizable()
                .frame(width: 32, height: 32)
                .clipShape(RoundedRectangle(cornerRadius: 9, style: .continuous))
                .accessibilityHidden(true)
            Text("Shedbell")
                .font(.title3.weight(.bold))
                .foregroundStyle(.black)
                .accessibilityAddTraits(.isHeader)
        }
        .fixedSize()
    }

    private func waiting(first: ShedRequest) -> some View {
        VStack(alignment: .leading, spacing: 14) {
            HStack(spacing: 6) {
                Circle().fill(anyConfirmed ? Theme.waiting : Theme.line).frame(width: 8, height: 8)
                Text(waitingTitle)
                    .font(.subheadline.weight(.semibold))
                    .foregroundStyle(.black)
            }
            .accessibilityElement(children: .combine)
            .accessibilityAddTraits(.isHeader)

            FocusCard(request: first.request, shedName: shedName(first), isConfirmed: first.isConfirmed) { model.openSession(first) }
                .id(first.id)
                .transition(.asymmetric(insertion: .scale(scale: 0.96).combined(with: .opacity), removal: .opacity))

            let rest = queue.dropFirst()
            if !rest.isEmpty {
                sectionTitle("Then")
                    .padding(.top, 6)
                ForEach(rest) { item in
                    ThenRow(request: item.request, shedName: shedName(item), isConfirmed: item.isConfirmed) { model.openSession(item) }
                }
            }
        }
    }

    /// Nothing pending: a calm card where the focus card would be.
    private var quiet: some View {
        VStack(spacing: 14) {
            Image(systemName: "bell.fill")
                .font(.system(size: 28, weight: .semibold))
                .foregroundStyle(.white)
                .frame(width: 72, height: 72)
                .background(Color.black, in: RoundedRectangle(cornerRadius: 22, style: .continuous))
                .accessibilityHidden(true)
            Text("Nothing needs you")
                .font(.title2.weight(.bold))
                .foregroundStyle(.black)
            Text("Shedbell rings this iPhone when an agent gets stuck.")
                .font(.body)
                .foregroundStyle(Theme.muted)
                .multilineTextAlignment(.center)
        }
        .frame(maxWidth: .infinity)
        .padding(.horizontal, 24)
        .padding(.vertical, 40)
        .background(Theme.card, in: RoundedRectangle(cornerRadius: Theme.cardRadius, style: .continuous))
        .accessibilityElement(children: .combine)
    }

    private var machines: some View {
        VStack(alignment: .leading, spacing: 10) {
            sectionTitle(sheds.count == 1 ? "Your Mac" : "Your Macs")
            card {
                ForEach(Array(sheds.enumerated()), id: \.element.id) { index, shed in
                    if index > 0 { rowDivider }
                    MachineRow(
                        name: shed.displayName,
                        reachability: inbox.reachability[shed.id],
                        isConnecting: model.connecting == shed.id
                    ) { model.connect(to: shed) }
                    .padding(.horizontal, 16)
                    .padding(.vertical, 12)
                }
            }
        }
    }

    private var recent: some View {
        VStack(alignment: .leading, spacing: 10) {
            sectionTitle("Recent")
            card {
                ForEach(Array(inbox.history.enumerated()), id: \.element.id) { index, item in
                    if index > 0 { rowDivider }
                    HistoryRow(request: item.request, shedName: shedName(item))
                }
            }
        }
    }

    private var problems: some View {
        VStack(alignment: .leading, spacing: 10) {
            ForEach(problemLines, id: \.self) { message in
                Label {
                    Text(message)
                        .font(.footnote)
                        .foregroundStyle(.black)
                } icon: {
                    Image(systemName: "exclamationmark.triangle.fill")
                        .foregroundStyle(Theme.waiting)
                }
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .padding(16)
        .background(Theme.card, in: RoundedRectangle(cornerRadius: 22, style: .continuous))
    }

    /// Every shed failed: why, in place of the requests. The machines stay listed below.
    private var unreachable: some View {
        VStack(spacing: 12) {
            Image(systemName: "wifi.slash")
                .font(.system(size: 26, weight: .semibold))
                .foregroundStyle(.black)
                .frame(width: 64, height: 64)
                .background(Theme.soft, in: RoundedRectangle(cornerRadius: 20, style: .continuous))
                .accessibilityHidden(true)
            Text(sheds.count == 1 ? "Can't reach your shed" : "Can't reach your sheds")
                .font(.title3.weight(.bold))
                .foregroundStyle(.black)
            Text(problemLines.joined(separator: "\n\n"))
                .font(.subheadline)
                .foregroundStyle(Theme.muted)
                .multilineTextAlignment(.center)
            Button("Try Again") { Task { await inbox.refresh(sheds: sheds) } }
                .buttonStyle(PrimaryButtonStyle(height: 48))
                .padding(.top, 6)
        }
        .frame(maxWidth: .infinity)
        .padding(24)
        .background(Theme.card, in: RoundedRectangle(cornerRadius: Theme.cardRadius, style: .continuous))
    }

    // MARK: - Pieces

    private func sectionTitle(_ text: String) -> some View {
        Text(text)
            .font(.footnote.weight(.semibold))
            .foregroundStyle(Theme.muted)
            .padding(.leading, 4)
            .accessibilityAddTraits(.isHeader)
    }

    private func card(@ViewBuilder _ content: () -> some View) -> some View {
        VStack(spacing: 0, content: content)
            .background(Theme.card, in: RoundedRectangle(cornerRadius: 22, style: .continuous))
    }

    private var rowDivider: some View {
        Divider().overlay(Theme.line).padding(.leading, 16)
    }

    /// Oldest first: the card on top stays put while new requests ring in behind it.
    private var queue: [ShedRequest] { inbox.requests.reversed() }

    private var anyConfirmed: Bool { inbox.requests.contains(where: \.isConfirmed) }

    /// Says "is" only of what a shed has confirmed since the app started.
    private var waitingTitle: String {
        let confirmed = inbox.requests.filter(\.isConfirmed).count
        if confirmed > 0 { return confirmed == 1 ? "1 agent is waiting" : "\(confirmed) agents are waiting" }
        return inbox.requests.count == 1 ? "1 agent was waiting" : "\(inbox.requests.count) agents were waiting"
    }

    private func shedName(_ item: ShedRequest) -> String? {
        inbox.showsShedNames ? item.shedName : nil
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
}
