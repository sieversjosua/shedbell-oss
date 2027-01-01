import SwiftUI

/// Full-screen live view of the blocked window.
struct SessionView: View {
    @EnvironmentObject private var model: AppModel
    @Environment(\.scenePhase) private var scenePhase
    @Environment(\.displayScale) private var displayScale
    @Environment(\.verticalSizeClass) private var verticalSizeClass
    @StateObject private var session: SessionController

    @State private var keyboardActive = false
    /// How far the keyboard for the shed covers the video area.
    @State private var keyboardOverlap: CGFloat = 0
    @State private var isZoomed = false
    @State private var resetZoomToken = 0
    @State private var showDecline = false
    @State private var declineNote = ""
    /// The finish sheet's answer; kept while the session is open.
    @State private var answerDraft = ""
    /// The finish sheet, and how it opened.
    @State private var finish: FinishMode?
    /// "I couldn't fix it" in the sheet: the decline note asks once the sheet is gone.
    @State private var declineAfterSheet = false
    @State private var showDoneNote = false
    @State private var showWindows = false
    @State private var doneNote = ""
    /// A passkey QR code currently on the shed's screen.
    @State private var passkeyLink: URL?
    /// A code already dealt with: it stays readable a moment longer than its prompt.
    @State private var usedPasskeyLink: URL?
    /// The code has been up for a moment. On Linux the shed's own question follows it and decides.
    @State private var passkeyLinkSettled = false
    @State private var passkeyHandoffFailed = false
    /// Demo only: how the trackpad works, until the first click.
    @State private var showGestureHint = true

    /// `session` is asked for once, when the screen appears.
    init(session: @autoclosure @escaping () -> SessionController) {
        _session = StateObject(wrappedValue: session())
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
            fieldPlace: session.loginFill.fieldPlace,
            hasField: session.loginFill.hasField,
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
        // An old picture must not pass for a live one.
        .opacity(session.isStale ? 0.4 : 1)
        .animation(.easeOut(duration: 0.2), value: session.isStale)
        .onGeometryChange(for: CGSize.self, of: { $0.size }) { size in
            guard size.width > 0, size.height > 0 else { return }
            session.start(viewport: size, displayScale: displayScale)
        }
        .overlay { statusOverlay.padding(.bottom, keyboardOverlap) }
        .overlay(alignment: .bottom) { gestureHint.padding(.bottom, keyboardOverlap) }
        .overlay(alignment: .bottom) { fitButton.padding(.bottom, keyboardOverlap) }
        .ignoresSafeArea(.container, edges: bleedEdges)
        // Like the top bar, clear of the Duo's column.
        .overlay(alignment: .top) { passkeyBanner }
        .overlay(alignment: .top) { copyNotice }
        .safeAreaInset(edge: .top, spacing: 0) {
            if session.loginFill.picker != nil {
                Color.clear.frame(height: 0).background { barBackground(edge: .top) }
            } else if !barsFloat {
                topBar
            }
        }
        .safeAreaInset(edge: .bottom, spacing: 0) {
            if let picker = session.loginFill.picker {
                inlineLogin(picker).ignoresSafeArea(.container, edges: bleedEdges)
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
        // Only the AutoFill fields ride on the keyboard. SessionCanvas moves the video for the
        // shed's keyboard; nothing else moves.
        .ignoresSafeArea(session.loginFill.picker != nil ? [] : .keyboard, edges: .bottom)
        .background(Theme.background.ignoresSafeArea())
        .foregroundStyle(.black)
        .preferredColorScheme(.light)
        .statusBarHidden(barsFloat)
        .persistentSystemOverlays(.hidden)
        .animation(.easeInOut(duration: 0.2), value: session.phase)
        .animation(.easeInOut(duration: 0.2), value: session.unreachable)
        .animation(.easeInOut(duration: 0.2), value: isZoomed)
        .animation(.spring(duration: 0.3), value: showsDeadEnd)
        .animation(.spring(duration: 0.3), value: session.passkeys.isShown)
        .task(id: passkeyLink) {
            passkeyLinkSettled = false
            try? await Task.sleep(for: .seconds(1.5))
            if !Task.isCancelled { passkeyLinkSettled = passkeyLink != nil }
        }
        .onChange(of: session.passkeys.question?.id) { _, id in
            if id == nil { usedPasskeyLink = passkeyLink }
        }
        .sheet(isPresented: Binding { session.passkeys.isShown } set: { session.passkeys.isShown = $0 }) { PasskeySheet(prompt: session.passkeys) }
        .animation(.spring(duration: 0.3), value: session.copyNotice)
        .sensoryFeedback(trigger: session.copyNotice) { _, notice in
            notice.map { $0.succeeded ? .success : .warning }
        }
        .animation(.easeInOut(duration: 0.25), value: showGestureHint)
        .alert("Couldn't hand the passkey to iOS", isPresented: $passkeyHandoffFailed) {
            Button("OK", role: .cancel) {}
        } message: {
            Text("Approve it on the shed instead, or scan the code with the Camera app on another device.")
        }
        .onAppear {
            UIApplication.shared.isIdleTimerDisabled = session.keepsPhoneAwake
        }
        .onChange(of: session.keepsPhoneAwake) { _, awake in
            UIApplication.shared.isIdleTimerDisabled = awake
        }
        .onDisappear {
            UIApplication.shared.isIdleTimerDisabled = false
            session.stop()
        }
        .onChange(of: session.loginFill.picker?.id) { _, id in
            // Also when it opens by itself.
            if id != nil { handOverKeyboard() }
        }
        .onChange(of: scenePhase) { _, phase in session.scenePhaseChanged(phase) }
        .onChange(of: session.isFinished) { _, finished in
            guard finished, let outcome = session.outcome else { return }
            model.finishLater(PendingFinish(
                shed: session.shed,
                requestID: session.requestID,
                reason: session.request?.reason ?? "this request",
                outcome: outcome,
                request: session.request))
        }
        .sensoryFeedback(.success, trigger: session.isFinished) { _, finished in finished }
        .sheet(item: $finish, onDismiss: {
            if declineAfterSheet {
                declineAfterSheet = false
                showDecline = true
            }
        }) { mode in
            FinishSheet(
                agent: session.request?.agent,
                prompt: session.request?.ask ?? "Anything to send back?",
                copiedLength: session.copiedTextLength,
                pullOnOpen: mode == .pullCopied,
                fetchCopied: { try await session.copiedText() },
                send: { answer in
                    finish = nil
                    session.resolve(answer: answer)
                },
                decline: {
                    declineAfterSheet = true
                    finish = nil
                },
                text: $answerDraft)
        }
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

    /// Landscape: a bar floats over the video, no wider than it needs to be.
    @ViewBuilder
    private func floating(_ bar: some View, maxWidth: CGFloat) -> some View {
        if #available(iOS 26, *) {
            // The buttons are glass themselves; a panel would only hide more of the window.
            bar.frame(maxWidth: maxWidth)
        } else {
            let panel = RoundedRectangle(cornerRadius: 28, style: .continuous)
            bar
                .padding(.vertical, 2)
                .frame(maxWidth: maxWidth)
                .background(Theme.card.opacity(0.94), in: panel)
                .overlay(panel.strokeBorder(Theme.line, lineWidth: 1))
                .shadow(color: .black.opacity(0.08), radius: 12, y: 4)
                .padding(.horizontal, 12)
                .padding(.vertical, 6)
        }
    }

    private var topBar: some View {
        GlassGroup { topBarContent }
            .padding(.horizontal, barsFloat ? 10 : 16)
            .padding(.vertical, 8)
            .background { barBackground(edge: .top) }
    }

    /// Glass needs none in portrait either, except behind the clock while the window runs on
    /// under it: zoomed, or moved up by a keyboard.
    @ViewBuilder
    private func barBackground(edge: VerticalEdge) -> some View {
        if #available(iOS 26, *) {
            if edge == .top, isZoomed || keyboardOverlap > 0 || session.loginFill.picker != nil, !barsFloat {
                LinearGradient(
                    stops: [
                        .init(color: Theme.background, location: 0),
                        .init(color: Theme.background.opacity(0.9), location: 0.5),
                        .init(color: Theme.background.opacity(0), location: 1),
                    ],
                    startPoint: .top, endPoint: .bottom)
                    .ignoresSafeArea(edges: bleedEdges.union(.top))
                    .allowsHitTesting(false)
            }
        } else if !barsFloat, session.loginFill.picker == nil {
            Theme.card.ignoresSafeArea(edges: edge == .top ? .top : .bottom)
                .overlay(alignment: edge == .top ? .bottom : .top) { Theme.line.frame(height: 1) }
        }
    }

    private var topBarContent: some View {
        HStack(spacing: 10) {
            Button {
                if session.isRemote { disconnect() } else { model.closeSession() }
            } label: {
                Image(systemName: session.isRemote ? "xmark" : "chevron.left")
            }
            .buttonStyle(RoundChromeButtonStyle())
            .accessibilityLabel(session.isRemote ? "Disconnect" : "Back to inbox")

            HStack(spacing: 10) {
                heading
                    .frame(maxWidth: .infinity, alignment: .leading)

                if isDemo, session.phase == .live {
                    DemoPill(style: .onDark)
                } else {
                    // Connected but without a picture isn't live to the human yet.
                    ConnectionBadge(
                        phase: session.phase == .live && !session.hasVideo ? .connecting : session.phase,
                        isStale: session.isStale,
                        isUnreachable: session.unreachable != nil)
                }
            }
            .modifier(TitlePill())

            Button {
                showWindows = true
            } label: {
                Image(systemName: "macwindow.on.rectangle")
            }
            .buttonStyle(RoundChromeButtonStyle())
            .accessibilityLabel("Show another window")
        }
    }

    /// Two lines at most: the reason and who asks, or a long reason alone. Always as tall as two
    /// lines: a push opens before the reason is known, and another canvas would connect again.
    private var heading: some View {
        ZStack(alignment: .leading) {
            Text(" ")
                .font(Self.titleFont)
                .lineLimit(barsFloat ? 1 : 2, reservesSpace: true)
                .hidden()
            ViewThatFits(in: .horizontal) {
                VStack(alignment: .leading, spacing: 1) {
                    title.lineLimit(1)
                    if let subtitle {
                        Text(subtitle)
                            .font(.caption)
                            .foregroundStyle(Theme.muted)
                            .lineLimit(1)
                    }
                }
                title.lineLimit(barsFloat ? 1 : 2)
            }
        }
    }

    private static let titleFont = Font.subheadline.weight(.semibold)

    private var title: Text {
        Text(session.isRemote ? session.shed.displayName : session.request?.reason ?? " ")
            .font(Self.titleFont)
    }

    private var subtitle: String? {
        session.isRemote ? "Remote session" : session.request?.context
    }

    private var bottomBar: some View {
        VStack(spacing: 0) {
            if session.request?.ask != nil, let length = session.copiedTextLength, !isEnded {
                copiedCard(length)
            }
            actionRow
        }
        // Keep the canvas stable when focus moves between login fields.
        .overlay(alignment: .top) {
            loginOptions
                .fixedSize(horizontal: false, vertical: true)
                .alignmentGuide(.top) { $0[.bottom] }
        }
        .animation(.spring(duration: 0.3), value: session.copiedTextLength)
        .background { barBackground(edge: .bottom) }
        // The keyboard and the sheets are glass too: the black button would show through as a smear.
        // With a hardware keyboard only the key bar comes up, right over this one.
        .opacity(keyboardOverlap > 0 || keyboardActive || finish != nil || showWindows ? 0 : 1)
        .animation(.easeInOut(duration: 0.2), value: keyboardActive || finish != nil || showWindows)
        .accessibilityHidden(keyboardActive)
    }

    @ViewBuilder
    private var loginOptions: some View {
        if canInteract, session.hasVideo, session.loginOffer != nil || session.loginFill.browserSite != nil {
            GlassGroup { HStack(spacing: 10) {
                if let offer = session.loginOffer {
                    loginButton(offer)
                } else if session.loginFill.browserSite != nil {
                    Label("Select the login field on the Mac screen", systemImage: "cursorarrow.click")
                        .font(.subheadline)
                        .frame(maxWidth: .infinity, minHeight: 44)
                        .glass(in: Capsule(), fallback: .clear)
                }
                if let target = session.loginFill.macTarget, canOfferMac {
                    Menu {
                        Button { useOnePassword(target) } label: {
                            Label("1Password on Mac", systemImage: "desktopcomputer")
                        }
                        Text("May require unlocking 1Password on the Mac.")
                    } label: {
                        Image(systemName: "ellipsis")
                    }
                    .buttonStyle(BarButtonStyle(iconOnly: true))
                    .accessibilityLabel("More login options")
                }
            } }
            .padding(.horizontal, 16)
            .padding(.vertical, 6)
            .background {
                if #unavailable(iOS 26) {
                    Theme.card.overlay(alignment: .top) { Theme.line.frame(height: 1) }
                }
            }
        }
    }

    /// Something was just copied on the Mac and the agent wants an answer: one tap sends it.
    private func copiedCard(_ length: Int) -> some View {
        Button {
            finish = .pullCopied
        } label: {
            HStack(spacing: 12) {
                Image(systemName: "doc.on.clipboard.fill")
                    .font(.body.weight(.semibold))
                    .foregroundStyle(.white)
                    .frame(width: 36, height: 36)
                    .background(Theme.waiting, in: RoundedRectangle(cornerRadius: 10, style: .continuous))
                VStack(alignment: .leading, spacing: 1) {
                    Text("Copied on the Mac")
                        .font(.subheadline.weight(.semibold))
                    Text(length == 1 ? "1 character" : "\(length) characters")
                        .font(.caption)
                        .foregroundStyle(Theme.muted)
                        .monospacedDigit()
                }
                .frame(maxWidth: .infinity, alignment: .leading)
                Text("Send it")
                    .font(.subheadline.weight(.semibold))
                    .foregroundStyle(.white)
                    .padding(.horizontal, 16)
                    .frame(minHeight: 36)
                    .background(Color.black, in: Capsule())
            }
            .foregroundStyle(.black)
            .padding(10)
            .glass(interactive: true, in: RoundedRectangle(cornerRadius: 22, style: .continuous), fallback: Theme.background)
        }
        .buttonStyle(PressableStyle())
        .accessibilityElement(children: .ignore)
        .accessibilityLabel("Use text copied on the shed, \(length) characters")
        .accessibilityHint("Opens the answer with it filled in, to check before sending.")
        .accessibilityAddTraits(.isButton)
        .padding(.horizontal, 16)
        .padding(.top, 10)
        .transition(.move(edge: .bottom).combined(with: .opacity))
    }

    private var canOfferMac: Bool {
        if case .pickLogin = session.loginOffer { return true }
        return session.loginOffer == nil
    }

    private func startLogin() {
        session.loginFill.start()
        if session.loginFill.picker == nil { keyboardActive = false }
    }

    /// The login fields take the keyboard over from the shed's while it stays up: gone and back
    /// again, it would throw the picture down and up.
    private func handOverKeyboard() {
        guard keyboardActive else { return }
        let picker = session.loginFill.picker?.id
        Task {
            try? await Task.sleep(for: .seconds(1.5))
            // They never took it (then this has long been false): it mustn't type on the shed now.
            if session.loginFill.picker?.id == picker { keyboardActive = false }
        }
    }

    private func inlineLogin(_ picker: LoginFill.Picker) -> some View {
        VStack(spacing: 0) {
            HStack(spacing: 12) {
                Image(systemName: picker.code ? "number" : "key.fill")
                VStack(alignment: .leading, spacing: 2) {
                    Text(verbatim: picker.code ? (picker.site.isEmpty ? "One-time code" : "Code for \(KeyboardAccessoryBar.shortSite(picker.site))") : picker.site)
                        .font(.subheadline.weight(.semibold))
                        .fixedSize(horizontal: false, vertical: true)
                    Text(picker.code
                        ? "Codes from Messages and Mail show up above the keyboard."
                        // iOS can't tell a third-party app's sites apart: what it suggests by name may belong to another.
                        : "Tap the key on the keyboard. A login suggested next to it may be for another site.")
                        .font(.caption)
                        .foregroundStyle(.secondary)
                }
                Spacer()
                Button { session.loginFill.dismissPicker() } label: {
                    Image(systemName: "xmark")
                }
                .buttonStyle(RoundChromeButtonStyle())
                .accessibilityLabel(picker.code ? "Cancel code" : "Cancel AutoFill")
            }
            .padding(.horizontal, 16)
            InlineLoginFields(selection: picker, fill: session.loginFill)
                .id(picker.id)
                .frame(height: 60)
        }
        .padding(.top, 12)
        .modifier(LoginPanel())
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
        GlassGroup { HStack(spacing: 10) {
            Button {
                keyboardActive = true
            } label: {
                Image(systemName: "keyboard")
                    .accessibilityLabel("Show keyboard")
            }
            .buttonStyle(BarButtonStyle(iconOnly: true))
            .disabled(!canInteract)

            Menu {
                reloadButton
                Section { shortcuts }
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
        } }
        .disabled(isEnded)
        .padding(.horizontal, 16)
        .padding(.top, 10)
        .padding(.bottom, 8)
    }

    /// Ends a remote session on the shed too, so it stops capturing right away.
    private func disconnect() {
        model.endRemote(on: session.shed, requestID: session.requestID)
    }

    private var takesAnyKey: Bool { isDemo || model.inbox.takesAnyKey(shedID: session.shed.id) }

    @ViewBuilder private var reloadButton: some View {
        if takesAnyKey {
            Button("Reload Page", systemImage: "arrow.clockwise") { session.send(.key(.reload)) }
        }
    }

    @ViewBuilder private var shortcuts: some View {
        Button("Switch App (⌘Tab)", systemImage: "square.on.square") { session.send(.key(.switchApp)) }
        // Spotlight by default; Raycast or Alfred where they took the shortcut over.
        if takesAnyKey {
            Button("Search (⌘Space)", systemImage: "magnifyingglass") { session.send(.key(.spotlight)) }
        }
        Button("Escape", systemImage: "escape") { session.send(.key(.escape)) }
    }

    private var requestActionRow: some View {
        GlassGroup { HStack(spacing: 10) {
            Button {
                keyboardActive = true
            } label: {
                Image(systemName: "keyboard")
                    .accessibilityLabel("Show keyboard")
            }
            .buttonStyle(BarButtonStyle(iconOnly: true))
            .disabled(!canInteract)

            Menu {
                Button("Done with note…", systemImage: "text.bubble") { showDoneNote = true }
                Button("Can't fix…", systemImage: "xmark.circle", role: .destructive) { showDecline = true }
                Section { reloadButton.disabled(!canInteract) }
                Section("Keys") { shortcuts.disabled(!canInteract) }
            } label: {
                Image(systemName: "ellipsis")
                    .accessibilityLabel("More")
            }
            .buttonStyle(BarButtonStyle(iconOnly: true))

            Button {
                if session.request?.ask != nil {
                    // The agent wants something back: say what, then finish.
                    finish = .answer
                } else {
                    session.resolve()
                }
            } label: {
                ZStack {
                    Text("Done").opacity(session.isFinishing ? 0 : 1)
                    if session.isFinishing { ProgressView().tint(.white) }
                }
                .frame(maxWidth: .infinity)
            }
            .buttonStyle(BarButtonStyle(prominent: true))
        } }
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
        case .connecting where session.unreachable != nil:
            StatusCard(symbol: "wifi.exclamationmark", message: session.unreachable ?? "") {
                stillWaiting("Still trying. The session opens by itself.")
            }
        case .connecting where !session.hasVideo, .live where !session.hasVideo:
            VStack(spacing: 14) {
                ProgressView().tint(.black)
                Text(model.sheds.count > 1 ? "Connecting to \(session.shed.displayName)…" : "Connecting to your Mac…")
                    .font(.footnote)
                    .foregroundStyle(Theme.muted)
            }
            .transition(.opacity)
        case .disconnected(let message):
            StatusCard(symbol: "wifi.exclamationmark", message: message) {
                Button("Reconnect") { session.connect() }
                    .buttonStyle(PrimaryButtonStyle(height: 48))
            }
        case .shedNeedsAttention(let message):
            StatusCard(symbol: "desktopcomputer.trianglebadge.exclamationmark", title: "\(session.shed.displayName) needs a hand", message: message) {
                if session.waitsForUnlock {
                    stillWaiting("Opens by itself once it's unlocked.")
                } else {
                    Button("Try Again") { session.connect() }
                        .buttonStyle(PrimaryButtonStyle(height: 48))
                }
            }
        case .ended(let message) where session.isRemote:
            StatusCard(symbol: "desktopcomputer", message: message) {
                VStack(spacing: 10) {
                    Button("Connect Again") {
                        let shed = session.shed
                        model.closeSession()
                        model.connect(to: shed)
                    }
                    .buttonStyle(PrimaryButtonStyle(height: 48))
                    Button("Back to Inbox") { model.closeSession() }
                        .buttonStyle(SoftButtonStyle(height: 48))
                }
            }
        case .ended(let message):
            StatusCard(symbol: "checkmark.circle", message: message) {
                Button("Back to Inbox") { model.closeSession(handled: session.key) }
                    .buttonStyle(PrimaryButtonStyle(height: 48))
            }
        default:
            EmptyView()
        }
    }

    private func stillWaiting(_ text: String) -> some View {
        HStack(spacing: 10) {
            ProgressView().controlSize(.small).tint(.black)
            Text(text)
                .font(.footnote)
                .foregroundStyle(Theme.muted)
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
                    .foregroundStyle(.black)
                    .padding(.horizontal, 14)
                    .frame(minHeight: 40)
                    .glass(interactive: true, in: Capsule(), raised: true)
            }
            .buttonStyle(.plain)
            .frame(maxWidth: .infinity, alignment: .trailing)
            .padding(.trailing, 16)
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

    /// Over the window rather than in a bar: the keyboard hides the bottom one.
    @ViewBuilder private var copyNotice: some View {
        if let notice = session.copyNotice {
            Label {
                Text(notice.text)
            } icon: {
                Image(systemName: notice.succeeded ? "checkmark.circle.fill" : "exclamationmark.circle.fill")
                    .foregroundStyle(notice.succeeded ? Theme.done : Theme.waiting)
            }
            .font(.subheadline.weight(.semibold))
            .foregroundStyle(.black)
            .padding(.horizontal, 16)
            .frame(minHeight: 44)
            .glass(in: Capsule(), raised: true)
            .padding(.horizontal, 16)
            .padding(.top, barsFloat ? 72 : 10)
            .allowsHitTesting(false)
            .id(notice.id)
            .transition(.move(edge: .top).combined(with: .opacity))
        }
    }

    // MARK: - Passkey QR

    /// A prompt nothing in Shedbell can answer.
    private var showsDeadEnd: Bool {
        guard session.phase == .live else { return false }
        if session.passkeys.question != nil { return session.passkeys.isMissing }
        return passkeyLinkSettled && passkeyLink != usedPasskeyLink
    }

    @ViewBuilder private var passkeyBanner: some View {
        let prompt = session.passkeys
        if showsDeadEnd {
            PasskeyDeadEnd(
                site: prompt.question?.site,
                shedName: session.shed.displayName,
                nearby: passkeyLink.map { link in
                    { UIApplication.shared.open(link) { if !$0 { passkeyHandoffFailed = true } } }
                },
                otherWay: {
                    // Closes the browser's dialog; the page behind it has its other ways. The card goes
                    // at once, even if the browser is slow or keeps its dialog.
                    prompt.reset()
                    usedPasskeyLink = passkeyLink
                    session.send(.key(.escape))
                })
                .padding(.top, barsFloat ? 72 : 10)
                .transition(.move(edge: .top).combined(with: .opacity))
        } else if let question = prompt.question, !prompt.isShown, !prompt.isMissing {
            Button { prompt.isShown = true } label: {
                Label(question.kind == .make ? "Save passkey for \(question.site)" : "Sign in to \(question.site)",
                      systemImage: "person.badge.key.fill")
                    .font(.subheadline.weight(.semibold))
                    .foregroundStyle(.black)
                    .lineLimit(1)
                    .padding(.horizontal, 16)
                    .frame(minHeight: 44)
                    .glass(interactive: true, in: Capsule(), raised: true)
            }
            .buttonStyle(.plain)
            .padding(.horizontal, 16)
            .padding(.top, barsFloat ? 72 : 10)
            .transition(.move(edge: .top).combined(with: .opacity))
        }
    }
}

/// How the finish sheet opened: from Done, or from the copied-text card (pulls the Mac's clipboard).
private enum FinishMode: String, Identifiable {
    case answer, pullCopied
    var id: String { rawValue }
}

/// The window's name and state between the round buttons, like the address in Safari's bar.
private struct TitlePill: ViewModifier {
    func body(content: Content) -> some View {
        if #available(iOS 26, *) {
            content
                .padding(.leading, 18)
                .padding(.trailing, 8)
                .padding(.vertical, 4)
                .frame(minHeight: 44)
                .glass(in: RoundedRectangle(cornerRadius: 22, style: .continuous))
        } else {
            content
        }
    }
}

/// The AutoFill fields, as a glass panel above the keyboard. The glass is a layer behind them: a
/// paste control inside a clipped view is drawn blank and ignores taps.
private struct LoginPanel: ViewModifier {
    func body(content: Content) -> some View {
        if #available(iOS 26, *) {
            content
                .background { Color.clear.glass(in: RoundedRectangle(cornerRadius: 28, style: .continuous)) }
                .padding(.horizontal, 8)
                .padding(.bottom, 8)
        } else {
            content.background {
                Theme.card.ignoresSafeArea(edges: .bottom)
                    .overlay(alignment: .top) { Theme.line.frame(height: 1) }
            }
        }
    }
}

/// The round glass buttons in the session's top bar.
struct RoundChromeButtonStyle: ButtonStyle {
    @ScaledMetric(relativeTo: .body) private var side: CGFloat = 44
    @Environment(\.isEnabled) private var isEnabled

    func makeBody(configuration: Configuration) -> some View {
        let side = min(self.side, 52)
        configuration.label
            .font(.system(size: side * 0.38, weight: .semibold))
            .foregroundStyle(.black)
            .opacity(isEnabled ? 1 : 0.4)
            .frame(width: side, height: side)
            .contentShape(Circle())
            .glass(interactive: isEnabled, in: Circle(), fallback: Theme.soft, pressed: configuration.isPressed)
    }
}

/// The bottom bar's buttons: one height, glass like the round buttons up top; Done is black.
private struct BarButtonStyle: ButtonStyle {
    var prominent = false
    var iconOnly = false
    @Environment(\.isEnabled) private var isEnabled

    private static let height: CGFloat = 50

    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .font(.body.weight(prominent ? .semibold : .medium))
            .foregroundStyle(prominent ? Color.white : Color.black)
            .opacity(isEnabled ? 1 : 0.4)
            .padding(.horizontal, iconOnly ? 0 : 22)
            .frame(width: iconOnly ? Self.height : nil)
            .frame(minHeight: Self.height)
            .contentShape(Capsule())
            .glass(
                tint: prominent ? .black : Theme.lightGlass, interactive: isEnabled, in: Capsule(),
                fallback: prominent ? Color.black : Theme.soft, pressed: configuration.isPressed)
    }
}

/// Small status pill: a dot, plus a word when not live.
private struct ConnectionBadge: View {
    let phase: SessionController.Phase
    /// The picture is old: say so instead of "Live".
    let isStale: Bool
    /// Connecting, but the shed doesn't answer.
    let isUnreachable: Bool

    var body: some View {
        HStack(spacing: 6) {
            if (phase == .connecting || isStale) && !isUnreachable {
                dot.phaseAnimator([1.0, 0.35]) { dot, opacity in
                    dot.opacity(opacity)
                } animation: { _ in .easeInOut(duration: 0.8) }
            } else {
                dot
            }
            Text(label)
                .font(.caption.weight(.medium))
                .foregroundStyle(Theme.muted)
        }
        .padding(.horizontal, 10)
        .padding(.vertical, 6)
        .background(Theme.soft, in: Capsule())
        .accessibilityElement(children: .combine)
    }

    private var dot: some View {
        Circle().fill(color).frame(width: 7, height: 7)
    }

    private var color: Color {
        switch phase {
        case .live where isStale: Theme.waiting
        case .live: Theme.done
        case .connecting: isUnreachable ? Theme.decline : Theme.waiting
        case .disconnected: Theme.decline
        case .shedNeedsAttention: Theme.waiting
        case .ended, .closed: Theme.muted
        }
    }

    private var label: String {
        switch phase {
        case .live where isStale: "No signal"
        case .live: "Live"
        case .connecting where isUnreachable: "Offline"
        case .connecting: isStale ? "Reconnecting" : "Connecting"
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
            Theme.background.opacity(0.7)
            VStack(spacing: 10) {
                Image(systemName: symbol)
                    .font(.system(size: 26, weight: .semibold))
                    .foregroundStyle(.black)
                    .frame(width: 60, height: 60)
                    .background(Theme.soft, in: RoundedRectangle(cornerRadius: 18, style: .continuous))
                    .padding(.bottom, 4)
                    .accessibilityHidden(true)
                if let title {
                    Text(title)
                        .font(.headline)
                        .foregroundStyle(.black)
                        .multilineTextAlignment(.center)
                }
                Text(message)
                    .font(.subheadline)
                    .multilineTextAlignment(.center)
                    .foregroundStyle(Theme.muted)
                action
                    .controlSize(.large)
                    .padding(.top, 10)
            }
            .padding(.horizontal, 24)
            .padding(.vertical, 28)
            .frame(maxWidth: 340)
            .glass(in: RoundedRectangle(cornerRadius: Theme.cardRadius, style: .continuous), raised: true)
            .padding(24)
        }
        .transition(.opacity)
    }
}
