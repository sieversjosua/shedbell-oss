import SwiftUI

/// "Run as root on shed?" with the whole command, or "Use Face ID for sudo on shed?", then Face ID.
/// Like a 1Password approval it never opens a video session.
struct SudoView: View {
    static func shows(_ requestID: String) -> Bool { requestID.hasPrefix("r_su") }

    private let key: RequestKey
    @State private var approval: SudoApproval
    /// Where the command ends and the buttons begin, to know when all of it has been on screen.
    @State private var commandEnd: CGFloat?
    @State private var buttonsTop: CGFloat?
    @State private var hasSeenAll = false
    /// Loads again when it changes.
    @State private var attempt = 0
    @State private var biometry = OwnerCheck.biometrics
    @EnvironmentObject private var model: AppModel
    @Environment(\.scenePhase) private var scenePhase
    @Environment(\.verticalSizeClass) private var verticalSizeClass

    init(requestID: String, shed: any ShedService) {
        key = RequestKey(shed: shed.id, request: requestID)
        _approval = State(initialValue: SudoApproval(requestID: requestID, shed: shed, store: Self.store(for: shed)))
    }

    var body: some View {
        ScrollView {
            content
                .padding(.horizontal, 20)
                .padding(.top, 12)
                .padding(.bottom, 24)
                .frame(maxWidth: 560)
                .frame(maxWidth: .infinity)
        }
        .scrollBounceBehavior(.basedOnSize)
        // A long command goes on below the buttons; say so.
        .scrollIndicatorsFlash(onAppear: true)
        .background(Theme.background.ignoresSafeArea())
        .safeAreaInset(edge: .top, spacing: 0) { header }
        // Not glass: a command that goes on below must be cut off visibly, not blurred.
        .safeAreaInset(edge: .bottom, spacing: 0) {
            VStack(spacing: 4) { actions }
                .disabled(approval.isWorking)
                .padding(.horizontal, 20)
                .padding(.vertical, 8)
                .frame(maxWidth: 560)
                .frame(maxWidth: .infinity)
                .background(Theme.background)
                .onGeometryChange(for: CGFloat.self) { $0.frame(in: .named(Self.space)).minY } action: { buttonsTop = $0 }
        }
        .coordinateSpace(.named(Self.space))
        // Held for a moment, so that a layout still settling doesn't count.
        .task(id: endIsVisible) {
            guard endIsVisible, (try? await Task.sleep(for: .milliseconds(250))) != nil else { return }
            hasSeenAll = true
        }
        .animation(.easeInOut(duration: 0.2), value: hasSeenAll)
        .foregroundStyle(.black)
        .preferredColorScheme(.light)
        .task(id: attempt) { await approval.load() }
        .onChange(of: scenePhase) { _, phase in
            if phase == .active { biometry = OwnerCheck.biometrics }
        }
    }

    private static let space = "sudo"

    private var endIsVisible: Bool {
        guard let commandEnd, let buttonsTop else { return false }
        return commandEnd <= buttonsTop
    }

    private var header: some View {
        HStack(spacing: 10) {
            Image(systemName: "terminal.fill")
                .font(.subheadline)
                .frame(width: 32, height: 32)
                .background(Theme.card, in: Circle())
                .accessibilityHidden(true)
            Text("sudo")
                .font(.subheadline.weight(.semibold))
                .foregroundStyle(Theme.muted)
            Spacer()
            Button { close() } label: { Image(systemName: "xmark") }
                .buttonStyle(RoundChromeButtonStyle())
                .disabled(approval.isWorking)
                .accessibilityLabel("Close")
        }
        .padding(.horizontal, 20)
        .padding(.vertical, 8)
        .frame(maxWidth: 560)
        .frame(maxWidth: .infinity)
        .background(Theme.background)
    }

    @ViewBuilder
    private var content: some View {
        VStack(alignment: .leading, spacing: 18) {
            switch approval.phase {
            case .loading:
                ProgressView().tint(.black).frame(maxWidth: .infinity, minHeight: 160)
            case .failed:
                title("Can’t show this request")
            case .asking(let request):
                let host = request.host
                switch request {
                case .command(let statement, _):
                    title("Run as \(statement.runas.withVisibleControls) on \(host)?")
                    commandCard(statement)
                    if statement.runas == "root" {
                        detail("Root can change anything on \(host). Check the command and any files it runs.")
                    }
                case .setup(let question):
                    title("Set up sudo on \(host)?")
                    if let user = question.user { fact("Account", user.name, symbol: "person") }
                    detail("Review each command on this iPhone. Only Face ID or Touch ID can approve it.")
                    detail("Keep another way to administer \(host). Changing your enrolled face or fingerprints invalidates this key.")
                }
                if biometry == nil {
                    detail("Biometrics unavailable. Enable or unlock Face ID or Touch ID, then return to Shedbell.")
                }
            case .saved(let host, let fingerprint):
                title("Key saved on this iPhone")
                detail("Compare this fingerprint with the one on \(host). Continue setup only if they match.")
                fact("Key fingerprint", fingerprint, symbol: "key", color: .black)
                detail("Run the installer on \(host), then return to the inbox. Approve only `/usr/bin/id -u` to test this key.")
            case .missingKey(let host):
                title("No matching sudo key for \(host)")
                detail("Run `shedbell sudo setup` on \(host) to save one here.")
                detail("If another iPhone of yours has a key, approve the command there. It keeps waiting.")
            case .closed:
                title("Request closed")
                detail("The command is no longer waiting. The agent can run it again.")
            }
            if let problem = approval.problem {
                Label(problem, systemImage: "exclamationmark.circle")
                    .font(.footnote)
                    .foregroundStyle(Theme.muted)
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }

    private func title(_ text: String) -> some View {
        Text(text)
            .font(.title2.weight(.bold))
            .fixedSize(horizontal: false, vertical: true)
            .accessibilityAddTraits(.isHeader)
    }

    private func detail(_ text: LocalizedStringKey) -> some View {
        Text(text)
            .font(.subheadline)
            .foregroundStyle(Theme.muted)
            .fixedSize(horizontal: false, vertical: true)
    }

    /// Never shortened: what isn't shown can't be agreed to.
    private func commandCard(_ statement: SudoStatement) -> some View {
        VStack(alignment: .leading, spacing: 14) {
            VerbatimText(text: statement.commandLine, style: .body, weight: .medium, color: .black)
                .spoken("Command", statement.commandLine)
            fact("Accounts", "\(statement.user) → \(statement.runas)", symbol: "person", color: .black)
            let risky = statement.variables.filter(\.loadsCode)
            if !risky.isEmpty { loadsCode(risky) }
            Divider().overlay(Theme.line)
            VStack(alignment: .leading, spacing: 8) {
                if statement.program != statement.argv.first {
                    fact("Program", statement.program, symbol: "gearshape")
                }
                fact("Folder", statement.cwd, symbol: "folder")
                ForEach(Array(statement.variables.filter { !$0.loadsCode }.enumerated()), id: \.offset) { _, variable in
                    fact("Environment", variable.text, symbol: "dollarsign", color: .black)
                }
            }
        }
        .onGeometryChange(for: CGFloat.self) { $0.frame(in: .named(Self.space)).maxY } action: { commandEnd = $0 }
        .frame(maxWidth: .infinity, alignment: .leading)
        .padding(20)
        .background(Theme.card, in: RoundedRectangle(cornerRadius: 22, style: .continuous))
    }

    /// The part of the environment to look at before agreeing.
    private func loadsCode(_ variables: [SudoStatement.Variable]) -> some View {
        VStack(alignment: .leading, spacing: 8) {
            Label {
                Text("Can make it load other code")
            } icon: {
                Image(systemName: "exclamationmark.triangle.fill").foregroundStyle(Theme.waiting)
            }
            .font(.footnote.weight(.semibold))
            ForEach(Array(variables.enumerated()), id: \.offset) { _, variable in
                let text = variable.text.withVisibleControls
                VerbatimText(text: text, style: .footnote, weight: .medium, color: .black)
                    .spoken("Environment, can load other code", text)
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .padding(12)
        .background(Theme.waiting.opacity(0.12), in: RoundedRectangle(cornerRadius: 12, style: .continuous))
    }

    private func fact(_ name: String, _ value: String, symbol: String, color: Color = Theme.muted) -> some View {
        let text = value.withVisibleControls
        return HStack(alignment: .top, spacing: 8) {
            Image(systemName: symbol).frame(width: 18).accessibilityHidden(true)
            VerbatimText(text: text, style: .footnote, weight: .regular, color: UIColor(color))
                .spoken(name, text)
        }
        .font(.footnote)
        .foregroundStyle(Theme.muted)
    }

    @ViewBuilder
    private var actions: some View {
        switch approval.phase {
        case .loading:
            EmptyView()
        case .failed:
            Button("Try Again") { attempt += 1 }
                .buttonStyle(PrimaryButtonStyle())
        case .asking(let request):
            // Side by side where height is short.
            let layout = verticalSizeClass == .compact
                ? AnyLayout(HStackLayout(spacing: 10)) : AnyLayout(VStackLayout(spacing: 10))
            var isSetup: Bool { if case .setup = request { true } else { false } }
            let mustRead = !isSetup && !hasSeenAll
            if mustRead, commandEnd != nil, !endIsVisible {
                Label("Scroll to the end of the command to run it", systemImage: "arrow.down")
                    .font(.footnote)
                    .foregroundStyle(Theme.muted)
                    .padding(.vertical, 6)
            }
            layout {
                Button {
                    Task { await approval.approve(); closeIfAnswered() }
                } label: {
                    if approval.isWorking {
                        ProgressView().tint(.white)
                    } else {
                        if let biometry {
                            Label("\(isSetup ? "Save" : "Run") with \(biometry.name)", systemImage: biometry.symbol)
                        } else {
                            Label("Biometrics unavailable", systemImage: "lock.fill")
                        }
                    }
                }
                .buttonStyle(PrimaryButtonStyle())
                .disabled(mustRead || biometry == nil)
                Button("Decline") { Task { await approval.decline(); closeIfAnswered() } }
                    .buttonStyle(SoftButtonStyle())
            }
        case .missingKey:
            VStack(spacing: 10) {
                Button("Back to Inbox") { close() }
                    .buttonStyle(PrimaryButtonStyle())
                Button("Decline") { Task { await approval.decline(); closeIfAnswered() } }
                    .buttonStyle(SoftButtonStyle())
            }
        case .closed, .saved:
            Button("Back to Inbox") { close() }
                .buttonStyle(PrimaryButtonStyle())
        }
    }

    private func closeIfAnswered() {
        if case .saved = approval.phase { return }
        if approval.isAnswered { close() }
    }

    private func close() {
        // Another request may have taken the screen during Face ID.
        guard model.activeSession?.id == key.request, model.activeSession?.shed?.id == key.shed else { return }
        model.closeSession(handled: approval.isAnswered ? key : nil)
    }

    private static func store(for shed: any ShedService) -> PasskeyStore {
        #if DEBUG
        if shed is DemoShed { return demoStore }
        #endif
        return .shared
    }

    #if DEBUG
    /// Keep the demo key across launches so a command exercises the key saved during setup.
    private static let demoStore: PasskeyStore = {
        let store = PasskeyStore(service: "com.shedbell.passkeys.demo")
        if UserDefaults.standard.bool(forKey: "demoNoKey") { store.passkeys.forEach(store.remove) }
        return store
    }()
    #endif
}

private extension View {
    /// VoiceOver reads what it is and then all of it, with the punctuation it usually skips.
    func spoken(_ name: String, _ text: String) -> some View {
        accessibilityLabel(name)
            .accessibilityValue(Text(verbatim: text).speechAlwaysIncludesPunctuation())
    }
}

/// Monospaced, selectable text that wraps like a terminal and always runs left to right. SwiftUI's
/// `Text` hyphenates long words, which would show a command with hyphens it doesn't have.
struct VerbatimText: UIViewRepresentable {
    let text: String
    let style: UIFont.TextStyle
    let weight: UIFont.Weight
    let color: UIColor

    func makeUIView(context: Context) -> UITextView {
        let view = UITextView()
        view.isEditable = false
        view.isScrollEnabled = false
        view.backgroundColor = .clear
        view.textContainerInset = .zero
        view.textContainer.lineFragmentPadding = 0
        view.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
        return view
    }

    func updateUIView(_ view: UITextView, context: Context) {
        // Read so that SwiftUI updates the font when the text size changes.
        _ = context.environment.dynamicTypeSize
        view.attributedText = attributedText
    }

    var attributedText: NSAttributedString {
        let paragraph = NSMutableParagraphStyle()
        paragraph.baseWritingDirection = .leftToRight
        paragraph.alignment = .left
        paragraph.lineBreakMode = .byCharWrapping
        paragraph.hyphenationFactor = 0
        let size = UIFont.preferredFont(forTextStyle: style).pointSize
        return NSAttributedString(string: text, attributes: [
            // Hebrew or Arabic letters would otherwise reorder the digits and slashes around them.
            .writingDirection: [NSWritingDirection.leftToRight.rawValue | NSWritingDirectionFormatType.override.rawValue],
            .font: UIFont.monospacedSystemFont(ofSize: size, weight: weight),
            .foregroundColor: color, .paragraphStyle: paragraph, .ligature: 0,
        ])
    }

    func sizeThatFits(_ proposal: ProposedViewSize, uiView: UITextView, context: Context) -> CGSize? {
        guard let width = proposal.width, width > 0, width.isFinite else { return nil }
        return CGSize(width: width, height: uiView.sizeThatFits(CGSize(width: width, height: .infinity)).height)
    }
}
