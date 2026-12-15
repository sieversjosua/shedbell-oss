import UIKit

/// Keys the iOS keyboard lacks, in capsules by purpose: Tab and Esc, the arrows on demand, a saved
/// password, Copy on the shed, Paste, plus a dismiss button.
final class KeyboardAccessoryBar: UIInputView, UIInputViewAudioFeedback {
    private weak var keyInput: KeyInputView?
    private let arrowsToggle = UIButton()
    private let arrows = KeyboardAccessoryBar.capsule()
    private let tools = KeyboardAccessoryBar.capsule()
    private let spacer = UIView()
    private var loginKey = UIButton()
    private var loginDivider = UIView()
    private let loginOffer = UIButton()
    private var offerShown = false
    private var repeating: Task<Void, Never>?

    private var fullWidth: [NSLayoutConstraint] = []
    private var withinSafeArea: [NSLayoutConstraint] = []

    private static let keyHeight: CGFloat = 36
    private static let keyWidth: CGFloat = 33
    private static let fill = UIColor.systemGray4
    private static let pressedFill = UIColor.systemGray2

    var enableInputClicksWhenVisible: Bool { true }

    init(keyInput: KeyInputView) {
        self.keyInput = keyInput
        super.init(frame: CGRect(x: 0, y: 0, width: 0, height: 48), inputViewStyle: .keyboard)
        autoresizingMask = .flexibleWidth
        allowsSelfSizing = false

        let editing = Self.capsule()
        add([
            textKey("Tab", label: "Tab") { $0.onKey(.tab) },
            textKey("Esc", label: "Escape") { $0.onKey(.escape) },
        ], to: editing)

        let arrowKeys = [
            arrowKey("arrow.left", label: "Left arrow", .left),
            arrowKey("arrow.up", label: "Up arrow", .up),
            arrowKey("arrow.down", label: "Down arrow", .down),
            arrowKey("arrow.right", label: "Right arrow", .right),
        ]
        add(arrowKeys + [navigationMenu()], to: arrows)
        for key in arrowKeys.dropFirst() { key.widthAnchor.constraint(equalTo: arrowKeys[0].widthAnchor).isActive = true }
        arrows.setContentHuggingPriority(.init(100), for: .horizontal)
        arrows.isHidden = true

        arrowsToggle.configuration = keyConfiguration(symbol: "arrow.up.and.down.and.arrow.left.and.right")
        arrowsToggle.configuration?.cornerStyle = .capsule
        arrowsToggle.accessibilityLabel = "Arrow keys"
        arrowsToggle.configurationUpdateHandler = { button in
            button.configuration?.background.backgroundColor = button.isSelected ? .label : Self.fill
            button.configuration?.baseForegroundColor = button.isSelected ? .systemBackground : .label
        }
        arrowsToggle.addAction(UIAction { [weak self] _ in
            guard let self else { return }
            UIDevice.current.playInputClick()
            self.showArrows(!self.arrowsToggle.isSelected)
        }, for: .primaryActionTriggered)

        spacer.setContentHuggingPriority(.init(150), for: .horizontal)

        loginOffer.isHidden = true
        loginOffer.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
        loginOffer.setContentHuggingPriority(.init(100), for: .horizontal)
        loginOffer.addAction(UIAction { [weak self] _ in
            UIDevice.current.playInputClick()
            self?.keyInput?.onLogin()
        }, for: .primaryActionTriggered)

        // A saved login from this iPhone (Passwords, 1Password…), typed into the shed's field.
        loginKey = symbolKey("key", label: "Fill a saved login") { $0.onLogin() }
        // ⌘C on the shed; the shed's clipboard watcher then offers the text as an answer.
        let copy = symbolKey("doc.on.doc", label: "Copy on shed") { $0.onKey(.copy) }
        add([loginKey, copy, makePasteControl(target: keyInput)], to: tools)
        loginDivider = tools.arrangedSubviews[1]

        let dismiss = symbolKey("keyboard.chevron.compact.down", label: "Hide keyboard", resting: Self.fill) {
            _ = $0.resignFirstResponder()
        }

        let row = UIStackView(arrangedSubviews: [editing, arrowsToggle, arrows, loginOffer, spacer, tools, dismiss])
        row.alignment = .center
        row.spacing = 7
        row.translatesAutoresizingMaskIntoConstraints = false
        addSubview(row)
        NSLayoutConstraint.activate([
            row.topAnchor.constraint(equalTo: topAnchor),
            row.bottomAnchor.constraint(equalTo: bottomAnchor),
            arrowsToggle.widthAnchor.constraint(equalToConstant: 38),
            arrowsToggle.heightAnchor.constraint(equalToConstant: Self.keyHeight),
            dismiss.widthAnchor.constraint(equalToConstant: 38),
            dismiss.heightAnchor.constraint(equalToConstant: Self.keyHeight),
            loginOffer.heightAnchor.constraint(equalToConstant: Self.keyHeight),
        ])
        fullWidth = [
            row.leadingAnchor.constraint(equalTo: leadingAnchor, constant: 6),
            row.trailingAnchor.constraint(equalTo: trailingAnchor, constant: -6),
        ]
        withinSafeArea = [
            row.leadingAnchor.constraint(equalTo: safeAreaLayoutGuide.leadingAnchor, constant: 6),
            row.trailingAnchor.constraint(equalTo: safeAreaLayoutGuide.trailingAnchor, constant: -6),
        ]
        useRowInsets()
        registerForTraitChanges([UITraitVerticalSizeClass.self]) { (bar: KeyboardAccessoryBar, _) in
            bar.useRowInsets()
        }
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) is not supported") }

    override func didMoveToWindow() {
        super.didMoveToWindow()
        if window == nil { stopRepeating() }
    }

    /// As in `SessionView`: the keys may use iPhone Duo's camera column, but stay off the Dynamic
    /// Island sideways.
    private func useRowInsets() {
        let sideways = traitCollection.verticalSizeClass == .compact
        NSLayoutConstraint.deactivate(sideways ? fullWidth : withinSafeArea)
        NSLayoutConstraint.activate(sideways ? withinSafeArea : fullWidth)
    }

    /// The arrows are rarely needed, so they only take the row on request, and then at full size.
    func showArrows(_ shown: Bool) {
        guard shown != arrowsToggle.isSelected else { return }
        arrowsToggle.isSelected = shown
        arrowsToggle.accessibilityTraits = shown ? [.button, .selected] : .button
        if !shown { stopRepeating() }
        UIView.animate(withDuration: 0.22, delay: 0, options: [.beginFromCurrentState, .curveEaseOut]) {
            self.arrows.isHidden = !shown
            self.arrows.alpha = shown ? 1 : 0
            self.tools.isHidden = shown
            self.tools.alpha = shown ? 0 : 1
            self.spacer.isHidden = shown
            self.layoutIfNeeded()
        }
    }

    /// A login field with focus on the shed adds a labeled button for its site, in the arrows' place.
    func show(_ offer: LoginFill.Offer?) {
        offerShown = offer != nil
        if offerShown { showArrows(false) }
        arrowsToggle.isHidden = offerShown
        spacer.isHidden = offerShown
        loginKey.isHidden = offerShown
        loginDivider.isHidden = offerShown
        loginOffer.isHidden = !offerShown
        guard let offer else { return }

        var configuration = UIButton.Configuration.filled()
        configuration.cornerStyle = .capsule
        configuration.baseBackgroundColor = .label
        configuration.baseForegroundColor = .systemBackground
        configuration.imagePadding = 5
        configuration.contentInsets = NSDirectionalEdgeInsets(top: 6, leading: 10, bottom: 6, trailing: 12)
        configuration.titleLineBreakMode = .byTruncatingMiddle
        let symbol = if case .enterCode = offer { "number" } else { "key.fill" }
        configuration.image = UIImage(
            systemName: symbol, withConfiguration: UIImage.SymbolConfiguration(pointSize: 14, weight: .semibold))
        let title = switch offer {
        case .typePassword: "Type password"
        case .pickLogin(let site, _): site.map(Self.shortSite) ?? "Log in"
        case .enterCode: "Enter code"
        }
        configuration.attributedTitle = AttributedString(
            title, attributes: AttributeContainer([.font: UIFont.systemFont(ofSize: 14, weight: .semibold)]))
        loginOffer.configuration = configuration
        loginOffer.accessibilityLabel = switch offer {
        case .typePassword(let site): "Type the password for \(site ?? "this site")"
        case .pickLogin(let site, _): "Log in to \(site ?? "this site") with a saved login"
        case .enterCode(let site): "Enter the code for \(site ?? "this site")"
        }
    }

    /// `mediamarktsaturn.mirakl.net` → `mirakl.net`: the name a saved login is found by.
    static func shortSite(_ host: String) -> String {
        let labels = host.split(separator: ".")
        guard labels.count > 2 else { return host }
        // Two-part suffixes like co.uk keep three labels.
        let keep = labels[labels.count - 2].count <= 3 && labels.last?.count == 2 ? 3 : 2
        return labels.suffix(keep).joined(separator: ".")
    }

    private func makePasteControl(target: KeyInputView) -> UIPasteControl {
        let configuration = UIPasteControl.Configuration()
        configuration.displayMode = .iconOnly
        configuration.cornerStyle = .capsule
        configuration.baseForegroundColor = .label
        // A solid color: iOS only takes the tap from a paste control it can tell is legible.
        configuration.baseBackgroundColor = Self.fill
        let control = UIPasteControl(configuration: configuration)
        control.target = target
        control.translatesAutoresizingMaskIntoConstraints = false
        NSLayoutConstraint.activate([
            control.widthAnchor.constraint(equalToConstant: Self.keyWidth),
            control.heightAnchor.constraint(equalToConstant: Self.keyHeight - 4),
        ])
        return control
    }

    private static func capsule() -> UIStackView {
        let stack = UIStackView()
        stack.alignment = .center
        stack.backgroundColor = fill
        stack.layer.cornerRadius = keyHeight / 2
        stack.layer.cornerCurve = .continuous
        stack.clipsToBounds = true
        stack.isLayoutMarginsRelativeArrangement = true
        // Reaching into iPhone Duo's camera column must not widen the capsule.
        stack.insetsLayoutMarginsFromSafeArea = false
        stack.directionalLayoutMargins = NSDirectionalEdgeInsets(top: 0, leading: 3, bottom: 0, trailing: 3)
        stack.heightAnchor.constraint(equalToConstant: keyHeight).isActive = true
        return stack
    }

    /// Adds the keys with a hairline between them.
    private func add(_ keys: [UIView], to capsule: UIStackView) {
        for (index, key) in keys.enumerated() {
            if index > 0 {
                let divider = UIView()
                divider.backgroundColor = UIColor.label.withAlphaComponent(0.16)
                divider.translatesAutoresizingMaskIntoConstraints = false
                NSLayoutConstraint.activate([
                    divider.widthAnchor.constraint(equalToConstant: 1),
                    divider.heightAnchor.constraint(equalToConstant: 16),
                ])
                capsule.addArrangedSubview(divider)
            }
            capsule.addArrangedSubview(key)
        }
    }

    private func keyConfiguration(symbol: String? = nil) -> UIButton.Configuration {
        var configuration = UIButton.Configuration.plain()
        configuration.baseForegroundColor = .label
        configuration.cornerStyle = .capsule
        configuration.contentInsets = .zero
        if let symbol {
            configuration.image = UIImage(
                systemName: symbol, withConfiguration: UIImage.SymbolConfiguration(pointSize: 15, weight: .medium))
        }
        return configuration
    }

    private func textKey(_ title: String, label: String, action: @escaping @MainActor (KeyInputView) -> Void) -> UIButton {
        var configuration = keyConfiguration()
        configuration.attributedTitle = AttributedString(
            title, attributes: AttributeContainer([.font: UIFont.systemFont(ofSize: 14, weight: .medium)]))
        let button = key(configuration, label: label, width: 37)
        button.addAction(primaryAction(action), for: .primaryActionTriggered)
        return button
    }

    private func symbolKey(
        _ symbol: String, label: String, resting: UIColor = .clear, action: @escaping @MainActor (KeyInputView) -> Void
    ) -> UIButton {
        let button = key(keyConfiguration(symbol: symbol), label: label, width: Self.keyWidth, resting: resting)
        button.addAction(primaryAction(action), for: .primaryActionTriggered)
        return button
    }

    /// Beside the arrows: the navigation keys a phone keyboard lacks, one tap each.
    private func navigationMenu() -> UIButton {
        let entries: [(String, String, InputEvent.Key)] = [
            ("Home", "arrow.up.to.line", .home),
            ("End", "arrow.down.to.line", .end),
            ("Page Up", "chevron.up.2", .pageUp),
            ("Page Down", "chevron.down.2", .pageDown),
            ("Delete Forward", "delete.right", .forwardDelete),
        ]
        let button = key(keyConfiguration(symbol: "ellipsis"), label: "More keys", width: Self.keyWidth)
        button.showsMenuAsPrimaryAction = true
        button.menu = UIMenu(children: entries.map { title, symbol, key in
            UIAction(title: title, image: UIImage(systemName: symbol)) { [weak self] _ in self?.press(key) }
        })
        return button
    }

    /// Fires on touch down and repeats while held, like a key on the keyboard.
    private func arrowKey(_ symbol: String, label: String, _ key: InputEvent.Key) -> UIButton {
        let button = self.key(keyConfiguration(symbol: symbol), label: label, width: Self.keyWidth)
        button.addAction(UIAction { [weak self] _ in self?.startRepeating(key) }, for: .touchDown)
        button.addAction(UIAction { [weak self] _ in self?.stopRepeating() }, for: [.touchUpInside, .touchUpOutside, .touchCancel])
        return button
    }

    private func key(
        _ configuration: UIButton.Configuration, label: String, width: CGFloat, resting: UIColor = .clear
    ) -> UIButton {
        let button = UIButton(configuration: configuration)
        button.accessibilityLabel = label
        button.configurationUpdateHandler = { button in
            button.configuration?.background.backgroundColor = button.isHighlighted ? Self.pressedFill : resting
        }
        button.translatesAutoresizingMaskIntoConstraints = false
        // Weaker than the arrows' equal widths, which let them share a wider capsule.
        let preferredWidth = button.widthAnchor.constraint(equalToConstant: width)
        preferredWidth.priority = .defaultHigh
        NSLayoutConstraint.activate([
            preferredWidth,
            button.heightAnchor.constraint(equalToConstant: Self.keyHeight - 4),
        ])
        return button
    }

    private func primaryAction(_ action: @escaping @MainActor (KeyInputView) -> Void) -> UIAction {
        UIAction { [weak self] _ in
            guard let keyInput = self?.keyInput else { return }
            UIDevice.current.playInputClick()
            action(keyInput)
        }
    }

    private func startRepeating(_ key: InputEvent.Key) {
        stopRepeating()
        press(key)
        repeating = Task { [weak self] in
            try? await Task.sleep(for: .milliseconds(400))
            while !Task.isCancelled {
                self?.press(key)
                try? await Task.sleep(for: .milliseconds(80))
            }
        }
    }

    private func stopRepeating() {
        repeating?.cancel()
        repeating = nil
    }

    private func press(_ key: InputEvent.Key) {
        UIDevice.current.playInputClick()
        keyInput?.onKey(key)
    }
}
