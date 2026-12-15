import SwiftUI

/// Full-screen live view of the blocked window.
struct SessionView: View {
    @EnvironmentObject private var model: AppModel
    @Environment(\.scenePhase) private var scenePhase
    @Environment(\.verticalSizeClass) private var verticalSizeClass
    @StateObject private var session: SessionController

    @State private var keyboardActive = false
    /// How far the keyboard for the shed covers the video area.
    @State private var keyboardOverlap: CGFloat = 0
    @FocusState private var answerFocused: Bool
    @State private var isZoomed = false
    @State private var resetZoomToken = 0
    @State private var showDecline = false
    @State private var declineNote = ""
    /// The answer field's text; Done sends it too.
    @State private var answerDraft = ""
    @State private var showDoneNote = false
    @State private var showWindows = false
    @State private var doneNote = ""
    /// A passkey QR code currently on the shed's screen.
    @State private var passkeyLink: URL?
    @State private var passkeyHandoffFailed = false
    /// Demo only: how the trackpad works, until the first click.
    @State private var showGestureHint = true

    init(route: SessionRoute, shed: any ShedService) {
        _session = StateObject(wrappedValue: SessionController(route: route, shed: shed))
    }

    private var isDemo: Bool { model.demo != nil }

    /// Landscape: the bars float over the video instead of taking height from it.
    private var barsFloat: Bool { verticalSizeClass == .compact }
    /// iPhone Duo unfolded keeps a column beside the screen for its camera, all the way down. Only
    /// the top bar has to stay clear of it. Sideways, the side insets are real (Dynamic Island).
    private var bleedEdges: Edge.Set { barsFloat ? [] : .horizontal }

    var body: some View {
        SessionCanvas(
            playout: session.playout,
            loginOffer: session.loginOffer,
            onLogin: startLogin,
            keyboardActive: $keyboardActive,
            resetZoomToken: resetZoomToken,
            onInput: { event in
                session.send(event)
                if showGestureHint, case .pointer(.up, _, _) = event { showGestureHint = false }
            },
            onFirstFrame: { session.didShowFirstFrame() },
            onZoomChange: { isZoomed = $0 },
            onKeyboardOverlap: { overlap in
                withAnimation(.smooth(duration: 0.3)) { keyboardOverlap = overlap }
            },
            onPasskeyLink: { passkeyLink = $0 },
            diagnostics: session.diagnostics
        )
        .allowsHitTesting(session.loginFill.picker == nil)
        .onGeometryChange(for: CGSize.self, of: { $0.size }) { size in
            guard size.width > 0, size.height > 0 else { return }
            session.start(viewport: size)
        }
        .overlay { statusOverlay.padding(.bottom, keyboardOverlap) }
        .overlay(alignment: .top) { passkeyBanner }
        .overlay(alignment: .bottom) { gestureHint.padding(.bottom, keyboardOverlap) }
        .overlay(alignment: .bottom) { fitButton.padding(.bottom, keyboardOverlap) }
        .ignoresSafeArea(.container, edges: bleedEdges)
        .safeAreaInset(edge: .top, spacing: 0) {
            if !barsFloat && session.loginFill.picker == nil { topBar }
        }
        .safeAreaInset(edge: .bottom, spacing: 0) {
            if let picker = session.loginFill.picker {
                inlineLogin(picker)
            } else if !barsFloat {
                bottomBar.ignoresSafeArea(.container, edges: bleedEdges)
            }
        }
        .overlay(alignment: .top) {
            if barsFloat && session.loginFill.picker == nil { floating(topBar, maxWidth: 620) }
        }
        .overlay(alignment: .bottom) {
            if barsFloat && session.loginFill.picker == nil { floating(bottomBar, maxWidth: 480) }
        }
        // Local fields stay above the keyboard. SessionCanvas handles the remote keyboard.
        .ignoresSafeArea(answerFocused || session.loginFill.picker != nil ? [] : .keyboard, edges: .bottom)
        .animation(.smooth(duration: 0.3), value: answerFocused)
        .background(Color.black.ignoresSafeArea())
        .foregroundStyle(.white)
        .preferredColorScheme(.dark)
        .statusBarHidden()
        .persistentSystemOverlays(.hidden)
        .animation(.easeInOut(duration: 0.2), value: session.phase)
        .animation(.easeInOut(duration: 0.2), value: isZoomed)
        .animation(.spring(duration: 0.3), value: passkeyLink)
        .animation(.easeInOut(duration: 0.25), value: showGestureHint)
        .alert("Couldn't hand the passkey to iOS", isPresented: $passkeyHandoffFailed) {
            Button("OK", role: .cancel) {}
        } message: {
            Text("Approve it on the shed instead, or scan the code with the Camera app on another device.")
        }
        .onAppear {
            UIApplication.shared.isIdleTimerDisabled = true
        }
        .onDisappear {
            UIApplication.shared.isIdleTimerDisabled = false
            session.stop()
        }
        .onChange(of: scenePhase) { _, phase in session.scenePhaseChanged(phase) }
        .onChange(of: session.isFinished) { _, finished in
            guard finished, let outcome = session.outcome else { return }
            model.finishLater(PendingFinish(
                shed: session.shed,
                requestID: session.requestID,
                reason: session.request?.reason ?? "this request",
                outcome: outcome))
        }
        .sensoryFeedback(.success, trigger: session.isFinished) { _, finished in finished }
        .sheet(isPresented: $showWindows) {
            WindowPicker(load: { try await session.windows() }, choose: { await session.show(windowID: $0) })
        }
        .alert("Done, with a note", isPresented: $showDoneNote) {
            TextField("Message for the agent", text: $doneNote)
                .autocorrectionDisabled()
                .textInputAutocapitalization(.never)
            Button("Cancel", role: .cancel) {}
            Button("Done") { session.resolve(note: doneNote, answer: answerDraft) }
        } message: {
            Text("The agent reads this as a note from you, e.g. what you did or what's still missing.")
        }
        .alert("Can't fix this?", isPresented: $showDecline) {
            TextField("Note for the agent (optional)", text: $declineNote)
            Button("Cancel", role: .cancel) {}
            Button("Send") { session.decline(note: declineNote) }
        } message: {
            Text("The agent will hear that you couldn't help.")
        }
        .alert(
            "Something went wrong",
            isPresented: Binding(get: { session.actionError != nil }, set: { if !$0 { session.actionError = nil } })
        ) {
            Button("OK", role: .cancel) {}
        } message: {
            Text(session.actionError ?? "")
        }
    }

    // MARK: - Bars

    /// Landscape: a bar floats over the video as a dark panel, no wider than it needs to be.
    private func floating(_ bar: some View, maxWidth: CGFloat) -> some View {
        let panel = RoundedRectangle(cornerRadius: 28, style: .continuous)
        return bar
            .padding(.vertical, 2)
            .frame(maxWidth: maxWidth)
            .background(Color(white: 0.08).opacity(0.82), in: panel)
            .overlay(panel.strokeBorder(.white.opacity(0.1), lineWidth: 1))
            .padding(.horizontal, 12)
            .padding(.vertical, 6)
    }

    private var topBar: some View {
        HStack(spacing: 10) {
            Button {
                if session.isRemote { disconnect() } else { model.closeSession() }
            } label: {
                Image(systemName: "xmark")
            }
            .buttonStyle(RoundChromeButtonStyle())
            .accessibilityLabel(session.isRemote ? "Disconnect" : "Back to inbox")

            VStack(alignment: .leading, spacing: 1) {
                Text(session.isRemote ? session.shed.displayName : session.request?.reason ?? " ")
                    .font(.subheadline.weight(.semibold))
                    .lineLimit(barsFloat ? 1 : 2)
                if session.isRemote {
                    Text("Remote session")
                        .font(.caption)
                        .foregroundStyle(.white.opacity(0.6))
                } else if let context = session.request?.context {
                    Text(context)
                        .font(.caption)
                        .foregroundStyle(.white.opacity(0.6))
                        .lineLimit(1)
                }
            }
            .frame(maxWidth: .infinity, alignment: .leading)

            if isDemo, session.phase == .live {
                DemoPill(style: .onDark)
            } else {
                ConnectionBadge(phase: session.phase)
            }

            Button {
                showWindows = true
            } label: {
                Image(systemName: "macwindow.on.rectangle")
            }
            .buttonStyle(RoundChromeButtonStyle())
            .accessibilityLabel("Show another window")
        }
        .padding(.horizontal, barsFloat ? 10 : 16)
        .padding(.vertical, 8)
    }

    private var bottomBar: some View {
        VStack(spacing: 0) {
            if let ask = session.request?.ask {
                AnswerBar(
                    prompt: ask,
                    copiedLength: session.copiedTextLength,
                    fetchCopied: { try await session.copiedText() },
                    send: { session.resolve(answer: $0) },
                    text: $answerDraft,
                    focused: $answerFocused)
            }
            actionRow
        }
        // Keep the canvas stable when focus moves between login fields.
        .overlay(alignment: .top) {
            loginOptions
                .fixedSize(horizontal: false, vertical: true)
                .alignmentGuide(.top) { $0[.bottom] }
        }
        .accessibilityHidden(keyboardActive)
    }

    @ViewBuilder
    private var loginOptions: some View {
        if canInteract, session.hasVideo, session.loginOffer != nil || session.loginFill.browserSite != nil {
            HStack(spacing: 10) {
                if let offer = session.loginOffer {
                    loginButton(offer)
                } else if session.loginFill.browserSite != nil {
                    Label("Select the login field on the Mac screen", systemImage: "cursorarrow.click")
                        .font(.subheadline)
                        .frame(maxWidth: .infinity, minHeight: 44)
                }
                if let target = session.loginFill.macTarget, canOfferMac {
                    Menu {
                        Button { useOnePassword(target) } label: {
                            Label("1Password on Mac", systemImage: "desktopcomputer")
                        }
                        Text("May require unlocking 1Password on the Mac.")
                    } label: {
                        Image(systemName: "ellipsis")
                            .frame(width: 50, height: 50)
                            .background(.white.opacity(0.14), in: Circle())
                    }
                    .accessibilityLabel("More login options")
                }
            }
            .padding(.horizontal, 16)
            .padding(.vertical, 6)
            .background(.black.opacity(0.85))
        }
    }

    private var canOfferMac: Bool {
        if case .pickLogin = session.loginOffer { return true }
        return session.loginOffer == nil
    }

    private func startLogin() {
        keyboardActive = false
        answerFocused = false
        session.loginFill.start()
    }

    private func inlineLogin(_ picker: LoginFill.Picker) -> some View {
        VStack(spacing: 0) {
            HStack(spacing: 12) {
                Image(systemName: "key.fill")
                VStack(alignment: .leading, spacing: 2) {
                    Text(verbatim: picker.site)
                        .font(.subheadline.weight(.semibold))
                        .fixedSize(horizontal: false, vertical: true)
                    Text("Choose a saved login above the keyboard to fill on \(session.shed.displayName).")
                        .font(.caption)
                        .foregroundStyle(.secondary)
                }
                Spacer()
                Button { session.loginFill.cancelPicker() } label: {
                    Image(systemName: "xmark")
                        .frame(width: 44, height: 44)
                        .background(.white.opacity(0.14), in: Circle())
                }
                .accessibilityLabel("Cancel AutoFill")
            }
            .padding(.horizontal, 16)
            InlineLoginFields(selection: picker, fill: session.loginFill)
                .id(picker.id)
                .frame(height: 60)
        }
        .padding(.top, 6)
        .background(.black)
    }

    private func useOnePassword(_ target: AutofillTarget) {
        Task {
            do { try await session.loginFill.requestOnePassword(target) }
            catch { session.actionError = error.localizedDescription }
        }
    }

    private func loginButton(_ offer: LoginFill.Offer) -> some View {
        Button(action: startLogin) {
            Group {
                switch offer {
                case .pickLogin(let site, let field):
                    VStack(spacing: 2) {
                        Label(field == .password ? "AutoFill Password" : "AutoFill Login", systemImage: "key.fill")
                        if let site {
                            Text(verbatim: site)
                                .font(.caption)
                                .multilineTextAlignment(.center)
                                .fixedSize(horizontal: false, vertical: true)
                        }
                    }
                case .typePassword(let site):
                    Label(site.map { "Type password for \(KeyboardAccessoryBar.shortSite($0))" } ?? "Type password",
                          systemImage: "key.fill")
                case .enterCode(let site):
                    Label(site.map { "Enter code for \(KeyboardAccessoryBar.shortSite($0))" } ?? "Enter code",
                          systemImage: "number")
                }
            }
            .frame(maxWidth: .infinity)
        }
        .buttonStyle(BarButtonStyle())
    }

    @ViewBuilder
    private var actionRow: some View {
        if session.isRemote { remoteActionRow } else { requestActionRow }
    }

    /// A remote session has no agent waiting: the bar is for driving the shed and leaving it.
    private var remoteActionRow: some View {
        HStack(spacing: 10) {
            Button {
                keyboardActive = true
            } label: {
                Image(systemName: "keyboard")
                    .accessibilityLabel("Show keyboard")
            }
            .buttonStyle(BarButtonStyle(iconOnly: true))
            .disabled(!canInteract)

            Menu {
                Button("Switch App (⌘Tab)", systemImage: "square.on.square") { session.send(.key(.switchApp)) }
                // Spotlight by default; Raycast or Alfred where they took the shortcut over.
                Button("Search (⌘Space)", systemImage: "magnifyingglass") { session.send(.key(.spotlight)) }
                Button("Escape", systemImage: "escape") { session.send(.key(.escape)) }
            } label: {
                Image(systemName: "command")
                    .accessibilityLabel("Shortcuts")
            }
            .buttonStyle(BarButtonStyle(iconOnly: true))
            .disabled(!canInteract)

            Button {
                disconnect()
            } label: {
                Text("Disconnect").frame(maxWidth: .infinity)
            }
            .buttonStyle(BarButtonStyle(prominent: true))
        }
        .disabled(isEnded)
        .padding(.horizontal, 16)
        .padding(.top, 10)
        .padding(.bottom, 8)
    }

    /// Ends a remote session on the shed too, so it stops capturing right away.
    private func disconnect() {
        model.endRemote(on: session.shed, requestID: session.requestID)
    }

    private var requestActionRow: some View {
        HStack(spacing: 10) {
            Button("Can't fix") { showDecline = true }
                .buttonStyle(BarButtonStyle())

            Button {
                keyboardActive = true
            } label: {
                Image(systemName: "keyboard")
                    .accessibilityLabel("Show keyboard")
            }
            .buttonStyle(BarButtonStyle(iconOnly: true))
            .disabled(!canInteract)

            Button {
                // Text in the answer field goes along: people fill it, then reach for Done.
                session.resolve(answer: answerDraft)
            } label: {
                ZStack {
                    Text("Done").opacity(session.isFinishing ? 0 : 1)
                    if session.isFinishing { ProgressView().tint(.black) }
                }
                .frame(maxWidth: .infinity)
            }
            .buttonStyle(BarButtonStyle(prominent: true))
            .contextMenu {
                Button("Done with note…", systemImage: "text.bubble") { showDoneNote = true }
            }
        }
        .disabled(session.isFinishing || isEnded)
        .padding(.horizontal, 16)
        .padding(.top, 10)
        .padding(.bottom, 8)
    }

    // MARK: - Overlays

    private var canInteract: Bool { session.phase == .live }

    private var isEnded: Bool {
        if case .ended = session.phase { return true }
        return false
    }

    @ViewBuilder
    private var statusOverlay: some View {
        switch session.phase {
        case .connecting where !session.hasVideo, .live where !session.hasVideo:
            VStack(spacing: 14) {
                ProgressView().tint(.white)
                Text(model.sheds.count > 1 ? "Connecting to \(session.shed.displayName)…" : "Connecting to your shed…")
                    .font(.footnote)
                    .foregroundStyle(.white.opacity(0.6))
            }
            .transition(.opacity)
        case .disconnected(let message):
            StatusCard(symbol: "wifi.exclamationmark", message: message) {
                Button("Reconnect") { session.connect() }
                    .buttonStyle(.borderedProminent)
                    .tint(.white)
                    .foregroundStyle(.black)
            }
        case .shedNeedsAttention(let message):
            StatusCard(symbol: "desktopcomputer.trianglebadge.exclamationmark", title: "\(session.shed.displayName) needs a hand", message: message) {
                Button("Try Again") { session.connect() }
                    .buttonStyle(.borderedProminent)
                    .tint(.white)
                    .foregroundStyle(.black)
            }
        case .ended(let message) where session.isRemote:
            StatusCard(symbol: "desktopcomputer", message: message) {
                VStack(spacing: 10) {
                    Button("Connect Again") {
                        let shed = session.shed
                        model.closeSession()
                        model.connect(to: shed)
                    }
                    .buttonStyle(.borderedProminent)
                    .tint(.white)
                    .foregroundStyle(.black)
                    Button("Back to Inbox") { model.closeSession() }
                        .foregroundStyle(.white.opacity(0.8))
                }
            }
        case .ended(let message):
            StatusCard(symbol: "checkmark.circle", message: message) {
                Button("Back to Inbox") { model.closeSession(handled: session.key) }
                    .buttonStyle(.borderedProminent)
                    .tint(.white)
                    .foregroundStyle(.black)
            }
        default:
            EmptyView()
        }
    }

    @ViewBuilder
    private var fitButton: some View {
        if isZoomed {
            Button {
                resetZoomToken += 1
            } label: {
                Label("Fit", systemImage: "arrow.down.right.and.arrow.up.left")
                    .font(.footnote.weight(.semibold))
                    .padding(.horizontal, 14)
                    .padding(.vertical, 8)
                    .background(.ultraThinMaterial, in: Capsule())
            }
            .padding(.bottom, barsFloat && !keyboardActive ? 84 : 14)
            .transition(.opacity.combined(with: .scale(scale: 0.9)))
        }
    }

    @ViewBuilder
    private var gestureHint: some View {
        // Not in landscape: the floating bars leave no room for it.
        if isDemo, showGestureHint, !barsFloat, session.hasVideo, session.phase == .live {
            GestureHint()
                .padding(.bottom, 14)
                .transition(.opacity.combined(with: .move(edge: .bottom)))
        }
    }

    // MARK: - Passkey QR

    @ViewBuilder private var passkeyBanner: some View {
        if let link = passkeyLink {
            Button {
                UIApplication.shared.open(link) { opened in
                    if !opened { passkeyHandoffFailed = true }
                }
            } label: {
                HStack(spacing: 12) {
                    Image(systemName: "person.badge.key.fill")
                        .font(.title3)
                    VStack(alignment: .leading, spacing: 2) {
                        Text("Approve passkey with this iPhone")
                            .font(.subheadline.weight(.semibold))
                        Text("Works when this iPhone is near the shed")
                            .font(.caption)
                            .foregroundStyle(.secondary)
                    }
                }
                .padding(.horizontal, 16)
                .padding(.vertical, 12)
                .background(.ultraThinMaterial, in: Capsule())
            }
            .buttonStyle(.plain)
            .padding(.top, 72)
            .transition(.move(edge: .top).combined(with: .opacity))
        }
    }
}

/// The round buttons in the session's top bar: one size, the bottom bar's quiet fill.
struct RoundChromeButtonStyle: ButtonStyle {
    @ScaledMetric(relativeTo: .body) private var side: CGFloat = 36
    @Environment(\.isEnabled) private var isEnabled

    func makeBody(configuration: Configuration) -> some View {
        let side = min(self.side, 48)
        configuration.label
            .font(.system(size: side * 0.4, weight: .semibold))
            .foregroundStyle(.white)
            .frame(width: side, height: side)
            .background(.white.opacity(configuration.isPressed ? 0.26 : 0.14), in: Circle())
            .contentShape(Circle())
            .opacity(isEnabled ? 1 : 0.4)
            .animation(.easeOut(duration: 0.12), value: configuration.isPressed)
    }
}

/// The bottom bar's buttons: one height, the same quiet fill as the round buttons up top.
private struct BarButtonStyle: ButtonStyle {
    var prominent = false
    var iconOnly = false
    @Environment(\.isEnabled) private var isEnabled

    private static let height: CGFloat = 46

    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .font(.body.weight(prominent ? .semibold : .medium))
            .foregroundStyle(prominent ? Color.black : Color.white)
            .padding(.horizontal, iconOnly ? 0 : 22)
            .frame(width: iconOnly ? Self.height : nil)
            .frame(minHeight: Self.height)
            .background(prominent ? Color.white : Color.white.opacity(0.14), in: Capsule())
            .contentShape(Capsule())
            .opacity(isEnabled ? (configuration.isPressed ? 0.7 : 1) : 0.4)
            .animation(.easeOut(duration: 0.12), value: configuration.isPressed)
    }
}

/// Small status pill: a dot, plus a word when not live.
private struct ConnectionBadge: View {
    let phase: SessionController.Phase

    var body: some View {
        HStack(spacing: 6) {
            if phase == .connecting {
                dot.phaseAnimator([1.0, 0.35]) { dot, opacity in
                    dot.opacity(opacity)
                } animation: { _ in .easeInOut(duration: 0.8) }
            } else {
                dot
            }
            Text(label)
                .font(.caption.weight(.medium))
                .foregroundStyle(.white.opacity(0.8))
        }
        .padding(.horizontal, 10)
        .padding(.vertical, 6)
        .background(.white.opacity(0.1), in: Capsule())
        .accessibilityElement(children: .combine)
    }

    private var dot: some View {
        Circle().fill(color).frame(width: 7, height: 7)
    }

    private var color: Color {
        switch phase {
        case .live: .green
        case .connecting: .yellow
        case .disconnected: .red
        case .shedNeedsAttention: .orange
        case .ended, .closed: .gray
        }
    }

    private var label: String {
        switch phase {
        case .live: "Live"
        case .connecting: "Connecting"
        case .disconnected: "Offline"
        case .shedNeedsAttention: "Needs a Hand"
        case .ended, .closed: "Ended"
        }
    }
}

struct StatusCard<Action: View>: View {
    let symbol: String
    var title: String?
    let message: String
    @ViewBuilder let action: Action

    var body: some View {
        ZStack {
            Color.black.opacity(0.6)
            VStack(spacing: 10) {
                Image(systemName: symbol)
                    .font(.system(size: 34, weight: .regular))
                    .symbolRenderingMode(.hierarchical)
                    .foregroundStyle(.white.opacity(0.75))
                    .padding(.bottom, 4)
                    .accessibilityHidden(true)
                if let title {
                    Text(title)
                        .font(.headline)
                        .foregroundStyle(.white)
                        .multilineTextAlignment(.center)
                }
                Text(message)
                    .font(.subheadline)
                    .multilineTextAlignment(.center)
                    .foregroundStyle(.white.opacity(0.75))
                action
                    .controlSize(.large)
                    .padding(.top, 10)
            }
            .padding(.horizontal, 24)
            .padding(.vertical, 28)
            .frame(maxWidth: 340)
            .background(Color(white: 0.12), in: RoundedRectangle(cornerRadius: 28, style: .continuous))
            .padding(24)
        }
        .transition(.opacity)
    }
}
