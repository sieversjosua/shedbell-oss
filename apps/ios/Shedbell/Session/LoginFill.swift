import LocalAuthentication
import Observation
import UIKit

/// Fills a login saved on this iPhone (Passwords, 1Password or any other AutoFill app) into the login
/// form on the shed, typed like keys and never through a clipboard. The shed reports which field has
/// focus and on which site; iOS AutoFill supplies the login; the shed types it field by field and
/// never puts a password into a visible field.
@MainActor
@Observable
final class LoginFill {
    /// What the session can offer right now.
    enum Offer: Equatable {
        /// A login field has focus: pick a saved login for the site.
        case pickLogin(site: String?, field: ShedFocus.Field)
        /// The username step of a two-step login is done; its password waits for this password field.
        case typePassword(site: String?)
        /// The password just went in and this site now asks for text: most likely its one-time code.
        case enterCode(site: String?)
    }

    struct Picker: Identifiable {
        let id = UUID()
        let address: URL
        let site: String
        let field: ShedFocus.Field
    }

    private(set) var picker: Picker?
    private(set) var offer: Offer?
    var macTarget: AutofillTarget? { focus?.onePassword }
    var browserSite: String? { focus?.loginTarget?.site ?? macTarget?.site }

    /// nil while the shed doesn't report focus (older sheds): then a password is typed as text.
    private var focus: ShedFocus?
    private var authorization: LAContext?
    /// The password of a login whose username went in but whose password field wasn't there yet.
    /// Memory only, and only briefly.
    private var held: (value: String, site: String?, target: AutofillTarget?, until: Date)?
    private static let holdFor: TimeInterval = 120
    /// Set when a password went in, while a text field on the same site is probably the code's.
    private var codeExpected: (site: String?, until: Date)?
    private static let expectCodeFor: TimeInterval = 120
    /// AutoFill fills the whole password at once; typing by hand adds a character at a time.
    private static let autofillMinimumLength = 4

    private let shedName: String
    private let send: (InputEvent) -> Void
    private var autofillObserver: NSObjectProtocol?
    private var passwordLength = 0

    init(shedName: String = "the shed", send: @escaping (InputEvent) -> Void) {
        self.shedName = shedName
        self.send = send
    }

    func shedFocusChanged(_ focus: ShedFocus) {
        if focus.onePassword != self.focus?.onePassword { cancelAuthorization() }
        if focus.field != self.focus?.field || focus.site != self.focus?.site
            || focus.loginTarget != self.focus?.loginTarget {
            cancelPicker()
        }
        self.focus = focus
        // A two-step login briefly loses both the field and the site during navigation.
        // A real field without a matching host must never get the previous site's password.
        let betweenPages = focus.site == nil && focus.field == nil && focus.loginTarget == nil
        if let held, held.until <= Date() || (!betweenPages && (held.site != focus.site || held.target != focus.loginTarget)) {
            self.held = nil
        }
        if let codeExpected, codeExpected.until < Date() || focus.site.map({ $0 != codeExpected.site }) == true {
            self.codeExpected = nil
        }
        updateOffer()
    }

    /// The shed typed a login; with `password` false, the password waits for the next step.
    func shedFilled(password: Bool) {
        if password {
            held = nil
            expectCode()
        }
        updateOffer()
    }

    func reset() {
        cancelAuthorization()
        cancelPicker()
        stopWatchingAutofill()
        focus = nil
        held = nil
        codeExpected = nil
        offer = nil
    }

    /// Approve exactly the page the user tapped. A focus change away and back also
    /// invalidates an in-flight prompt, even if the host and window end up matching again.
    func requestOnePassword(
        _ target: AutofillTarget,
        authenticate: (LAContext, String) async throws -> Bool = { context, reason in
            try await context.evaluatePolicy(.deviceOwnerAuthentication, localizedReason: reason)
        }
    ) async throws {
        guard authorization == nil, focus?.onePassword == target else { return }
        let context = LAContext()
        authorization = context
        defer { if authorization === context { authorization = nil } }
        let reason = "Allow 1Password on your Mac to fill and submit a login for \(target.site)?"
        do {
            guard try await authenticate(context, reason), authorization === context, !Task.isCancelled else { return }
        } catch {
            guard authorization === context else { return }
            if let error = error as? LAError, [.userCancel, .systemCancel, .appCancel].contains(error.code) { return }
            throw error
        }
        held = nil
        codeExpected = nil
        updateOffer()
        send(.onePassword(target))
    }

    private func cancelAuthorization() {
        authorization?.invalidate()
        authorization = nil
    }

    /// The login button, in the session or above the keyboard.
    func start() {
        switch offer {
        case .typePassword:
            guard let held, held.until > Date() else {
                self.held = nil
                return updateOffer()
            }
            self.held = nil
            sendPassword(held.value)
            expectCode()
            updateOffer()
        case .pickLogin(let site, let field):
            guard let site, let address = SiteFormSheet.address(forSite: site) else {
                return presentAlertPicker(site: site, field: field)
            }
            if let target = focus?.loginTarget, target.site != site { return }
            picker = Picker(address: address, site: site, field: field)
        case .enterCode(let site):
            presentCodeSheet(site: site)
        case nil where focus == nil:
            presentLegacyPicker()
        case nil where focus?.unreadable == true:
            present(alert(
                title: "Can't fill a login here",
                message: "This browser doesn't show Shedbell its fields, so a saved login can't go in safely. Type it with the keyboard, or quit the browser on \(shedName) and open it from its launcher."))
        case nil:
            present(alert(
                title: "Tap the field first",
                message: "Tap the username or password field on \(shedName), then fill the login."))
        }
    }

    private func updateOffer() {
        guard let field = focus?.field else {
            offer = nil
            return
        }
        if field == .password, let held, held.until > Date() {
            offer = .typePassword(site: focus?.site)
        } else if field == .text, let codeExpected, codeExpected.until > Date() {
            offer = .enterCode(site: focus?.site)
        } else {
            offer = .pickLogin(site: focus?.site, field: field)
        }
    }

    private func expectCode() {
        codeExpected = (focus?.site, Date().addingTimeInterval(Self.expectCodeFor))
    }

    // MARK: - Picker

    func cancelPicker() {
        picker = nil
    }

    /// The WebKit callback can arrive after dismissal, a reconnect, or a switch away and back.
    func picked(_ selection: Picker, username: String, password: String) {
        guard picker?.id == selection.id else { return }
        cancelPicker()
        fill(username: username, password: password, into: selection.field, site: selection.site)
    }

    private func sendPassword(_ password: String) {
        if let target = focus?.loginTarget {
            send(.login(user: "", password: password, target: target))
        } else {
            send(.fill(password, .password))
        }
    }

    /// A code from AutoFill or the clipboard, pasted because split code fields only take a paste. Not
    /// a code after all: Cancel brings the login button back.
    private func presentCodeSheet(site: String?) {
        let cancelled = { [weak self] in
            self?.codeExpected = nil
            self?.updateOffer()
        }
        guard let site, let address = SiteFormSheet.address(forSite: site) else { return cancelled() }
        present(SiteFormSheet.presentingCode(
            title: "Code for \(KeyboardAccessoryBar.shortSite(site))", address: address,
            onFill: { [weak self] filled in
                guard case .code(let code) = filled else { return }
                self?.send(.paste(code))
                cancelled()
            },
            onCancel: cancelled))
    }

    /// Without a host, use native AutoFill fields for the current login step.
    private func presentAlertPicker(site: String?, field: ShedFocus.Field) {
        let alert = LoginSheet(
            title: site.map { "Log in to \($0)" } ?? "Fill a saved login",
            message: "Pick your saved login. Shedbell types it into the form on \(shedName).",
            preferredStyle: .alert)
        alert.addAction(cancelAction())
        if field == .text {
            alert.addTextField { text in
                text.textContentType = .username
                text.placeholder = "Username"
            }
        }
        alert.addTextField { text in
            text.isSecureTextEntry = true
            text.textContentType = .password
            text.placeholder = "Password"
        }
        let submit = { [weak self, weak alert] in
            guard let self, let alert else { return }
            stopWatchingAutofill()
            fill(username: alert.login.username, password: alert.login.password, into: field, site: site)
        }
        alert.addAction(UIAlertAction(title: "Fill", style: .default) { _ in submit() })
        if let password = alert.textFields?.last {
            passwordLength = 0
            autofillObserver = NotificationCenter.default.addObserver(
                forName: UITextField.textDidChangeNotification, object: password, queue: .main
            ) { [weak self, weak alert] _ in
                MainActor.assumeIsolated {
                    let length = (password.text ?? "").count
                    defer { self?.passwordLength = length }
                    guard let alert, self?.passwordLength == 0, length >= Self.autofillMinimumLength else { return }
                    // A whole password at once: AutoFill picked a login. No extra tap.
                    alert.dismiss(animated: true)
                    submit()
                }
            }
        }
        present(alert)
    }

    func fill(username: String, password: String, into field: ShedFocus.Field, site: String?) {
        guard !password.isEmpty, focus?.site == site, focus?.field == field else { return }
        switch field {
        case .password:
            sendPassword(password)
            expectCode()
        case .text:
            guard !username.isEmpty else { return }
            // The shed types the username, tabs on, and types the password if a password field is
            // next; otherwise the password waits for the next step (`shedFilled`).
            held = (password, site, focus?.loginTarget, Date().addingTimeInterval(Self.holdFor))
            send(.login(user: username, password: password, target: focus?.loginTarget))
        }
        updateOffer()
    }

    private func stopWatchingAutofill() {
        if let autofillObserver { NotificationCenter.default.removeObserver(autofillObserver) }
        autofillObserver = nil
    }

    /// Sheds that don't report focus: type into whatever has focus, as before.
    private func presentLegacyPicker() {
        let alert = alert(
            title: "Fill a password",
            message: "Pick a saved password. Shedbell types it into the field that has focus on \(shedName).")
        alert.addTextField { field in
            field.isSecureTextEntry = true
            field.textContentType = .password
            field.placeholder = "Password"
        }
        alert.addAction(UIAlertAction(title: "Type It", style: .default) { [weak self, weak alert] _ in
            guard let password = alert?.textFields?.first?.text, !password.isEmpty else { return }
            self?.send(.text(password))
        })
        present(alert)
    }

    private func alert(title: String, message: String) -> UIAlertController {
        let alert = UIAlertController(title: title, message: message, preferredStyle: .alert)
        alert.addAction(cancelAction())
        return alert
    }

    private func cancelAction() -> UIAlertAction {
        UIAlertAction(title: "Cancel", style: .cancel) { [weak self] _ in self?.stopWatchingAutofill() }
    }

    private func present(_ controller: UIViewController) {
        let window = UIApplication.shared.connectedScenes
            .compactMap { ($0 as? UIWindowScene)?.keyWindow }
            .first
        window?.rootViewController.map(Self.topmost)?.present(controller, animated: true)
    }

    private static func topmost(_ controller: UIViewController) -> UIViewController {
        controller.presentedViewController.map(topmost) ?? controller
    }
}

/// The saved-login picker. It looks like a login form to iOS, which offers to save any username and
/// password that leave the screen filled in, for this app and not the site they belong to. So the
/// fields hand over their text and end up empty before the sheet goes.
private final class LoginSheet: UIAlertController {
    /// Taken once, as the first reader finds it.
    lazy var login: (username: String, password: String) = {
        let login = (username: textFields?.dropLast().first?.text ?? "", password: textFields?.last?.text ?? "")
        textFields?.forEach { $0.text = nil }
        return login
    }()

    override func viewWillDisappear(_ animated: Bool) {
        _ = login
        super.viewWillDisappear(animated)
    }
}
