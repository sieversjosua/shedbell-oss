import SwiftUI
import UniformTypeIdentifiers

struct LoginApproval: Decodable, Sendable, Equatable {
    let site: String
    let reason: String
    let accessRequestId: String
    let entryId: String
    let accessRequestReference: String

    private struct Payload: Encodable {
        let version = 1
        let accessRequestReference: String
    }

    private struct Grant: Decodable {
        struct Entry: Decodable {
            struct Reference: Decodable { let reference: String }
            let entryId: String?
            let reference: Reference
        }
        let path: String
        let state: String
        let resolved: [Entry]
    }

    static let requestType = UTType(importedAs: "com.1password.access-request", conformingTo: .json)
    static let grantType = UTType(importedAs: "com.1password.access-grant", conformingTo: .json)

    func extensionItem() throws -> NSExtensionItem {
        let data = try JSONEncoder().encode(Payload(accessRequestReference: accessRequestReference))
        let provider = NSItemProvider()
        provider.registerDataRepresentation(for: Self.requestType) { completion in
            completion(data, nil)
            return nil
        }
        let item = NSExtensionItem()
        item.attachments = [provider]
        return item
    }

    // Only the broker can verify the decision with 1Password. Never forward the grant itself.
    func accepts(_ data: Data) -> Bool {
        guard !entryId.isEmpty, !accessRequestId.isEmpty,
              let grant = try? JSONDecoder().decode(Grant.self, from: data),
              grant.state == "resolved" else { return false }
        let parts = grant.path.components(separatedBy: "/")
        guard parts.count == 5, !parts[1].isEmpty,
              parts == ["accounts", parts[1], "credential-broker-access-requests", accessRequestId, "status"]
        else { return false }
        let matches = grant.resolved.filter { $0.entryId == entryId }
        return matches.count == 1 && !matches[0].reference.reference.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
    }
}

struct OnePasswordActivity: UIViewControllerRepresentable, Identifiable {
    enum Outcome { case confirmed, cancelled, failed }
    let id = UUID()
    let request: LoginApproval
    let item: NSExtensionItem
    let finish: @MainActor (Outcome) -> Void

    func makeUIViewController(context: Context) -> UIActivityViewController { makeController() }

    func makeController() -> UIActivityViewController {
        let controller = UIActivityViewController(activityItems: [item], applicationActivities: nil)
        controller.excludedActivityTypes = [.copyToPasteboard, .airDrop, .mail, .message, .print, .saveToCameraRoll]
        controller.completionWithItemsHandler = { _, completed, items, error in
            guard completed, error == nil else {
                finish(error == nil ? .cancelled : .failed)
                return
            }
            let type = LoginApproval.grantType.identifier
            let providers = (items ?? []).compactMap { $0 as? NSExtensionItem }
                .flatMap { $0.attachments ?? [] }
                .filter { $0.hasItemConformingToTypeIdentifier(type) }
            guard providers.count == 1 else { finish(.failed); return }
            providers[0].loadDataRepresentation(forTypeIdentifier: type) { data, error in
                let valid = error == nil && data.map(request.accepts) == true
                Task { @MainActor in finish(valid ? .confirmed : .failed) }
            }
        }
        return controller
    }

    func updateUIViewController(_ controller: UIActivityViewController, context: Context) {}
}
