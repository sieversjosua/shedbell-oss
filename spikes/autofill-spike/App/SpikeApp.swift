import AuthenticationServices
import SwiftUI
import WebKit
import os

private let log = Logger(subsystem: "com.shedbell.spike", category: "app")

@main
struct SpikeApp: App {
    var body: some Scene {
        WindowGroup { SpikeView() }
    }
}

struct SpikeView: View {
    @State private var site = "account.mirakl.net"
    @State private var received = "nothing yet"
    @State private var native = false
    @State private var user = ""
    @State private var password = ""
    @State private var showWeb = false
    @State private var useSimulated = false
    @State private var providerState = "?"

    var body: some View {
        NavigationStack {
            Form {
                Section("Provider") {
                    Text(providerState).accessibilityIdentifier("providerState")
                    Button("Enable provider") {
                        ASSettingsHelper.requestToTurnOnCredentialProviderExtension { on in
                            providerState = on ? "on" : "off"
                        }
                    }
                }
                Section("Site") {
                    TextField("site", text: $site)
                        .textInputAutocapitalization(.never)
                        .accessibilityIdentifier("site")
                    Toggle("loadSimulatedRequest", isOn: $useSimulated).accessibilityIdentifier("simulated")
                    Button("Open web sheet") { showWeb = true }
                }
                Section("Native fields") {
                    TextField("Username", text: $user).textContentType(.username).accessibilityIdentifier("nativeUser")
                    SecureField("Password", text: $password).textContentType(.password)
                    Text("Lengths: \(user.count), \(password.count)")
                }
                Section("Received") {
                    Text(received).accessibilityIdentifier("received")
                }
            }
            .navigationTitle("Autofill spike")
            .sheet(isPresented: $showWeb) {
                WebForm(site: site, simulated: useSimulated) { message in
                    received = message
                    log.notice("received \(message, privacy: .public)")
                }
                .presentationDetents([.medium, .large])
            }
        }
    }
}

struct WebForm: UIViewRepresentable {
    let site: String
    let simulated: Bool
    let onMessage: (String) -> Void

    static let html = """
    <!doctype html><html><head>
    <meta name="viewport" content="width=device-width,initial-scale=1">
    <meta http-equiv="Content-Security-Policy" content="default-src 'none'; style-src 'unsafe-inline'; script-src 'unsafe-inline'">
    <style>input{font-size:17px;width:90%;margin:8px;padding:12px}</style></head>
    <body>
    <form id="f" method="post" action="/login" onsubmit="return false">
      <input id="u" name="username" type="email" autocomplete="username" placeholder="Username">
      <input id="p" name="password" type="password" autocomplete="current-password" placeholder="Password">
      <input id="c" name="otp" inputmode="numeric" autocomplete="one-time-code" placeholder="Code">
    </form>
    <script>
    // Lengths only: on a real phone these are real logins, and this ends up on screen and in the log.
    const post = () => webkit.messageHandlers.fill.postMessage(
      JSON.stringify({user:u.value.length,password:p.value.length,code:c.value.length,origin:location.origin}));
    for (const e of [u,p,c]) { e.addEventListener('input', post); e.addEventListener('change', post); }
    post();
    </script></body></html>
    """

    func makeCoordinator() -> Coordinator { Coordinator(onMessage: onMessage) }

    func makeUIView(context: Context) -> WKWebView {
        let config = WKWebViewConfiguration()
        config.websiteDataStore = .nonPersistent()
        config.userContentController.add(context.coordinator, name: "fill")
        let web = WKWebView(frame: .zero, configuration: config)
        web.isInspectable = true
        let url = URL(string: "https://\(site)/")!
        if simulated {
            let response = HTTPURLResponse(
                url: url, statusCode: 200, httpVersion: "HTTP/1.1",
                headerFields: ["Content-Type": "text/html; charset=utf-8"])!
            web.loadSimulatedResponse(URLRequest(url: url), response: response, html: Self.html)
        } else {
            web.loadHTMLString(Self.html, baseURL: url)
        }
        return web
    }

    func updateUIView(_ uiView: WKWebView, context: Context) {}

    final class Coordinator: NSObject, WKScriptMessageHandler {
        let onMessage: (String) -> Void
        init(onMessage: @escaping (String) -> Void) { self.onMessage = onMessage }
        func userContentController(_ controller: WKUserContentController, didReceive message: WKScriptMessage) {
            onMessage(message.body as? String ?? "?")
        }
    }
}

private extension WKWebView {
    func loadSimulatedResponse(_ request: URLRequest, response: URLResponse, html: String) {
        loadSimulatedRequest(request, response: response, responseData: Data(html.utf8))
    }
}
