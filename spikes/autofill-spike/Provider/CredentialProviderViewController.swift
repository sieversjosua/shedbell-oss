import AuthenticationServices
import UIKit
import os

private let log = Logger(subsystem: "com.shedbell.spike", category: "provider")

final class CredentialProviderViewController: ASCredentialProviderViewController {
    private let label = UILabel()
    private var isCode = false

    override func viewDidLoad() {
        super.viewDidLoad()
        view.backgroundColor = .systemBackground
        label.numberOfLines = 0
        label.accessibilityIdentifier = "providerSaw"
        let use = UIButton(type: .system, primaryAction: UIAction(title: "Use fake login") { [weak self] _ in
            self?.finish()
        })
        use.accessibilityIdentifier = "useFakeLogin"
        let stack = UIStackView(arrangedSubviews: [label, use])
        stack.axis = .vertical
        stack.spacing = 20
        stack.translatesAutoresizingMaskIntoConstraints = false
        view.addSubview(stack)
        NSLayoutConstraint.activate([
            stack.centerYAnchor.constraint(equalTo: view.centerYAnchor),
            stack.leadingAnchor.constraint(equalTo: view.leadingAnchor, constant: 20),
            stack.trailingAnchor.constraint(equalTo: view.trailingAnchor, constant: -20),
        ])
    }

    private func saw(_ kind: String, _ identifiers: [ASCredentialServiceIdentifier]) {
        let list = identifiers.map { "\($0.type == .URL ? "url" : "domain"):\($0.identifier)" }.joined(separator: ", ")
        let line = "\(kind): [\(list)]"
        log.notice("saw \(line, privacy: .public)")
        loadViewIfNeeded()
        label.text = line
    }

    override func prepareCredentialList(for serviceIdentifiers: [ASCredentialServiceIdentifier]) {
        saw("passwords", serviceIdentifiers)
    }

    override func prepareOneTimeCodeCredentialList(for serviceIdentifiers: [ASCredentialServiceIdentifier]) {
        isCode = true
        saw("codes", serviceIdentifiers)
    }

    override func prepareInterfaceForUserChoosingTextToInsert() {
        log.notice("saw text-to-insert")
        loadViewIfNeeded()
        label.text = "text-to-insert"
    }

    private func finish() {
        guard isCode else {
            extensionContext.completeRequest(
                withSelectedCredential: ASPasswordCredential(user: "spike@example.com", password: "fake-spike-password"))
            return
        }
        Task { await extensionContext.completeOneTimeCodeRequest(using: ASOneTimeCodeCredential(code: "123456")) }
    }
}
