import SwiftUI
import UIKit
import WebKit

/// The form behind the login button when the shed reports the site. A native field can't say which
/// site it's for (iOS tells password managers an app's own associated domains and nothing else), so
/// 1Password and Passwords would open without a match. A web view reports its page's address, so this
/// form sits at the site's address: it's loaded from here, never from the network, and hands its text
/// to the app. What fills it is still the password manager's own confirmation, nothing gets sent to
/// the site, and the fields end up empty so iOS has no login to offer to save.
@MainActor
final class SiteFormSheet: UIViewController {
    enum Form {
        case login, password, code
    }

    enum Filled {
        case login(username: String, password: String)
        case code(String)
    }

    private static let handlerName = "fill"
    /// No code is this long: it's something else on the clipboard.
    private static let longestCode = 32
    /// The page's padding above its first field.
    private static let formInset: CGFloat = 8

    private let form: Form
    private let address: URL
    private let onFill: (Filled) -> Void
    private let webView: WKWebView
    private var finished = false
    private var pageLoaded = false
    private var appeared = false

    /// The address for the form, for a host the shed reported; nil if it isn't a plain host name.
    static func address(forSite site: String) -> URL? {
        let allowed = CharacterSet(charactersIn: "abcdefghijklmnopqrstuvwxyz0123456789.-")
        let host = site.lowercased()
        guard !host.isEmpty, host.unicodeScalars.allSatisfy(allowed.contains) else { return nil }
        var components = URLComponents()
        components.scheme = "https"
        components.host = host
        components.path = "/"
        return components.url
    }

    fileprivate init(
        form: Form, address: URL, onFill: @escaping (Filled) -> Void
    ) {
        self.form = form
        self.address = address
        self.onFill = onFill
        let configuration = WKWebViewConfiguration()
        configuration.websiteDataStore = .nonPersistent()
        webView = FormWebView(frame: .zero, configuration: configuration)
        super.init(nibName: nil, bundle: nil)
        pasteConfiguration = UIPasteConfiguration(forAccepting: NSString.self)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) is not supported") }

    override func viewDidLoad() {
        super.viewDidLoad()
        // Light like the rest of the app, also inline above the keyboard.
        overrideUserInterfaceStyle = .light
        view.backgroundColor = .clear

        webView.isOpaque = false
        webView.backgroundColor = .clear
        webView.scrollView.isScrollEnabled = false
        webView.scrollView.contentInsetAdjustmentBehavior = .never
        webView.navigationDelegate = self
        webView.configuration.userContentController.add(self, name: Self.handlerName)

        webView.translatesAutoresizingMaskIntoConstraints = false
        view.addSubview(webView)
        let safeArea = view.safeAreaLayoutGuide
        NSLayoutConstraint.activate([
            webView.topAnchor.constraint(equalTo: safeArea.topAnchor),
            webView.heightAnchor.constraint(equalToConstant: 60),
            // Up to the panel's edges, also beside iPhone Duo's camera column.
            webView.leadingAnchor.constraint(equalTo: view.leadingAnchor),
        ])
        if form == .code {
            addPasteControl()
        } else {
            webView.trailingAnchor.constraint(equalTo: view.trailingAnchor).isActive = true
        }
        webView.loadHTMLString(Self.page(form), baseURL: address)
    }

    private func addPasteControl() {
        let safeArea = view.safeAreaLayoutGuide
        let paste = makePasteControl()
        paste.setContentHuggingPriority(.required, for: .horizontal)
        paste.setContentCompressionResistancePriority(.required, for: .horizontal)
        view.addSubview(paste)
        NSLayoutConstraint.activate([
            paste.topAnchor.constraint(equalTo: safeArea.topAnchor, constant: Self.formInset),
            paste.trailingAnchor.constraint(equalTo: view.trailingAnchor, constant: -16),
            webView.trailingAnchor.constraint(equalTo: paste.leadingAnchor, constant: 4),
        ])
    }

    /// One tap for a code copied in Mail, Messages or an authenticator. 1Password also copies a site's
    /// code as it fills the login, if that's turned on there.
    private func makePasteControl() -> UIPasteControl {
        let configuration = UIPasteControl.Configuration()
        configuration.displayMode = .iconAndLabel
        configuration.cornerStyle = .capsule
        configuration.baseForegroundColor = .white
        // A solid color: iOS only takes the tap from a paste control it can tell is legible.
        configuration.baseBackgroundColor = .black
        let control = UIPasteControl(configuration: configuration)
        control.target = self
        control.translatesAutoresizingMaskIntoConstraints = false
        NSLayoutConstraint.activate([
            control.heightAnchor.constraint(equalToConstant: 44),
        ])
        return control
    }

    override func paste(itemProviders: [NSItemProvider]) {
        guard let provider = itemProviders.first(where: { $0.canLoadObject(ofClass: NSString.self) }) else { return }
        _ = provider.loadObject(ofClass: NSString.self) { [weak self] object, _ in
            guard let string = object as? NSString else { return }
            let code = (string as String).trimmingCharacters(in: .whitespacesAndNewlines)
            Task { @MainActor in
                guard !code.isEmpty, code.count <= Self.longestCode else { return }
                self?.finish(.code(code))
            }
        }
    }

    override func viewDidAppear(_ animated: Bool) {
        super.viewDidAppear(animated)
        appeared = true
        focusFirstField()
    }

    /// The suggestions live on the keyboard, so it comes up by itself, once the page is there and the
    /// sheet has settled.
    private func focusFirstField() {
        guard pageLoaded, appeared, view.window != nil else { return }
        view.layoutIfNeeded()
        webView.becomeFirstResponder()
        webView.evaluateJavaScript("(username || secret).focus({preventScroll:true})")
    }

    override func viewWillDisappear(_ animated: Bool) {
        appeared = false
        webView.evaluateJavaScript("form.reset()")
        super.viewWillDisappear(animated)
    }

    override func viewDidDisappear(_ animated: Bool) {
        super.viewDidDisappear(animated)
        webView.configuration.userContentController.removeScriptMessageHandler(forName: Self.handlerName)
    }

    private func finish(_ filled: Filled) {
        guard !finished else { return }
        finished = true
        onFill(filled)
    }

    /// Keep the user-visible destination outside the page. Only the local fields receive input.
    private static func page(_ form: Form) -> String {
        let username = form == .login ? """
            <input id="username" name="username" autocomplete="username" autocapitalize="none" \
            autocorrect="off" spellcheck="false" placeholder="Username" required>
            """ : ""
        let fields = form == .code ? """
            <input id="secret" name="code" autocomplete="one-time-code" autocapitalize="none" \
            autocorrect="off" spellcheck="false" placeholder="Code" required><button type="submit">Fill</button>
            """ : """
            \(username)
            <input id="secret" name="password" type="password" autocomplete="current-password" \
            placeholder="Password" required><button type="submit">Fill</button>
            """
        return """
        <!doctype html>
        <html><head>
        <meta name="viewport" content="width=device-width,initial-scale=1,user-scalable=no">
        <meta http-equiv="Content-Security-Policy"
          content="default-src 'none'; form-action 'none'; style-src 'unsafe-inline'; script-src 'unsafe-inline'">
        <style>
          :root { color-scheme: light; }
          html, body { margin: 0; background: transparent; overflow: hidden; }
          form { display: flex; gap: 8px; padding: \(Int(formInset))px 16px; }
          input {
            box-sizing: border-box; min-width: 0; width: 100%; height: 44px; margin: 0 0 8px; padding: 0 12px;
            font: 17px -apple-system; color: #000; background: #F0F0F2;
            border: 0; border-radius: 10px; outline: 0; -webkit-appearance: none;
          }
          button { background: #000; color: #fff; font: 600 16px -apple-system;
            border: 0; border-radius: 22px; height: 44px; padding: 0 14px; }
          form:invalid button { display: none; }
          input::placeholder { color: #6E6E73; }
        </style></head>
        <body>
        <form id="form" method="post" action="/" autocomplete="on">
        \(fields)
        <input type="submit" hidden>
        </form>
        <script>
          const form = document.getElementById('form');
          const username = document.getElementById('username');
          const secret = document.getElementById('secret');
          const hand = () => {
            if (!secret.value || (username && !username.value)) return;
            const filled = { username: username ? username.value : '', secret: secret.value };
            form.reset();
            webkit.messageHandlers.\(handlerName).postMessage(filled);
          };
          let length = 0;
          secret.addEventListener('input', () => {
            const code = secret.autocomplete === 'one-time-code';
            const complete = code ? length === 0 && secret.value.length >= 4
              : secret.matches(':-webkit-autofill');
            length = secret.value.length;
            // Manual entry and paste require Fill or Return.
            if (complete) setTimeout(hand, 50);
          });
          form.addEventListener('submit', event => { event.preventDefault(); hand(); });
        </script>
        </body></html>
        """
    }
}

/// Without the arrows and checkmark above the keyboard: there is nothing to step through, and the
/// video needs the room.
private final class FormWebView: WKWebView {
    override var inputAccessoryView: UIView? { nil }
}

extension SiteFormSheet: WKScriptMessageHandler {
    nonisolated func userContentController(
        _ controller: WKUserContentController, didReceive message: WKScriptMessage
    ) {
        MainActor.assumeIsolated {
            guard message.frameInfo.isMainFrame,
                  let body = message.body as? [String: String],
                  let secret = body["secret"], !secret.isEmpty
            else { return }
            switch form {
            case .login, .password: finish(.login(username: body["username"] ?? "", password: secret))
            case .code: finish(.code(secret.trimmingCharacters(in: .whitespacesAndNewlines)))
            }
        }
    }
}

extension SiteFormSheet: WKNavigationDelegate {
    /// The form never leaves this page.
    nonisolated func webView(
        _ webView: WKWebView, decidePolicyFor navigationAction: WKNavigationAction,
        decisionHandler: @escaping @MainActor (WKNavigationActionPolicy) -> Void
    ) {
        MainActor.assumeIsolated {
            decisionHandler(navigationAction.navigationType == .other ? .allow : .cancel)
        }
    }

    nonisolated func webView(_ webView: WKWebView, didFinish navigation: WKNavigation!) {
        MainActor.assumeIsolated {
            pageLoaded = true
            focusFirstField()
        }
    }
}

/// Replaces the session controls while choosing a login. The live destination stays visible.
struct InlineLoginFields: UIViewControllerRepresentable {
    let selection: LoginFill.Picker
    let fill: LoginFill

    func makeUIViewController(context: Context) -> SiteFormSheet {
        SiteFormSheet(
            form: selection.code ? .code : selection.field == .password ? .password : .login, address: selection.address,
            onFill: { result in
                switch result {
                case .login(let username, let password): fill.picked(selection, username: username, password: password)
                case .code(let code): fill.picked(selection, code: code)
                }
            })
    }

    func updateUIViewController(_ controller: SiteFormSheet, context: Context) {}
}
