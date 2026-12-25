import CryptoKit
import Foundation
import LocalAuthentication
import Observation
import OSLog

/// Answers the passkey prompt of the browser on the shed (docs/protocol.md, "Passkeys"): shows whose
/// sign-in it is, asks for Face ID and signs.
@MainActor
@Observable
final class PasskeyPrompt {
    /// The prompt open on the shed.
    private(set) var question: PasskeyQuestion?
    /// What can answer a sign-in.
    private(set) var choices: [Passkey] = []
    /// The sheet; swiped away, the prompt on the shed stays and a banner brings it back.
    var isShown = false
    private(set) var isWorking = false
    private(set) var problem: String?

    /// A site wants a passkey this iPhone doesn't have.
    var isMissing: Bool { question?.kind == .get && choices.isEmpty }

    private let store: PasskeyStore
    private let keys: any PasskeyKeys
    private let send: (PasskeyAnswer) -> Void
    private let onSaved: (String) -> Void
    private static let log = Logger(subsystem: "com.shedbell.app", category: "passkeys")

    init(
        store: PasskeyStore, keys: any PasskeyKeys = EnclaveKeys(),
        send: @escaping (PasskeyAnswer) -> Void, onSaved: @escaping (String) -> Void = { _ in }
    ) {
        self.store = store
        self.keys = keys
        self.send = send
        self.onSaved = onSaved
    }

    func shedAsks(_ asked: PasskeyQuestion) {
        let held = store.passkeys(for: asked.site, among: asked.credentials)
        switch asked.kind {
        case .gone:
            if question?.id == asked.id { reset() }
        case .check:
            send(PasskeyAnswer(id: asked.id, credential: held.first?.id))
        case .get:
            open(asked, choices: held)
            if held.isEmpty { send(PasskeyAnswer(id: asked.id)) }
        case .make:
            if !asked.credentials.isEmpty, !held.isEmpty {
                send(PasskeyAnswer(id: asked.id, excluded: true))
            } else if asked.user != nil {
                open(asked, choices: [])
            }
        }
    }

    /// The prompt closed, or the session did.
    func reset() {
        question = nil
        choices = []
        isShown = false
        isWorking = false
        problem = nil
    }

    /// The person agreed: Face ID, then the signature goes to the shed.
    func confirm(_ passkey: Passkey? = nil) async {
        guard let question, !isWorking else { return }
        isWorking = true
        problem = nil
        let keys = keys
        do {
            let answer: PasskeyAnswer
            var new: Passkey?
            if question.kind == .make {
                (answer, new) = try await Task.detached { try Self.make(question, keys) }.value
            } else {
                guard let passkey else { return isWorking = false }
                answer = try await Task.detached { try Self.signIn(question, passkey, keys) }.value
            }
            // The prompt may have closed during Face ID.
            guard self.question?.id == question.id else { return }
            if let new { try store.save(new) }
            send(answer)
            reset()
            if new != nil { onSaved(question.site) }
        } catch {
            guard self.question?.id == question.id else { return }
            isWorking = false
            let cancelled = [LAError.userCancel, .appCancel, .systemCancel].contains((error as? LAError)?.code)
            Self.log.error("no signature: \(error.localizedDescription, privacy: .public)")
            if !cancelled { problem = "That didn’t work. Try again." }
        }
    }

    private func open(_ asked: PasskeyQuestion, choices: [Passkey]) {
        reset()
        self.choices = choices
        question = asked
        isShown = !isMissing
    }

    private nonisolated static func signIn(
        _ question: PasskeyQuestion, _ passkey: Passkey, _ keys: any PasskeyKeys
    ) throws -> PasskeyAnswer {
        let data = AuthenticatorData.signIn(site: question.site)
        let signature = try keys.sign(data + question.hash, with: passkey.key, reason: "Sign in to \(question.site)")
        return PasskeyAnswer(
            id: question.id, credential: passkey.id, authData: data, signature: signature, user: passkey.user)
    }

    private nonisolated static func make(
        _ question: PasskeyQuestion, _ keys: any PasskeyKeys
    ) throws -> (PasskeyAnswer, Passkey) {
        guard let user = question.user else { throw LAError(.invalidContext) }
        let (key, publicKey) = try keys.make()
        let id = SymmetricKey(size: .bits256).withUnsafeBytes { Data($0) }
        let data = AuthenticatorData.new(site: question.site, credential: id, publicKey: publicKey)
        let signature = try keys.sign(data + question.hash, with: key, reason: "Save a passkey for \(question.site)")
        return (
            PasskeyAnswer(id: question.id, credential: id, authData: data, signature: signature),
            Passkey(id: id, site: question.site, user: user.id, name: user.name, displayName: user.displayName, key: key))
    }
}
