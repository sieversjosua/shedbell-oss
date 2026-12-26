import CryptoKit
import Foundation
import LocalAuthentication
import Security

/// A passkey made in Shedbell: usable on sheds from anywhere, where a browser's QR code needs this
/// iPhone within Bluetooth range. Its private key never leaves the Secure Enclave.
struct Passkey: Codable, Equatable, Identifiable, Sendable {
    /// The credential id. Browsers leave out ids of any other length (docs/protocol.md).
    let id: Data
    /// The relying party: `github.com`.
    let site: String
    let user: Data
    let name: String
    let displayName: String
    var created = Date()
    /// The Secure Enclave's own wrapping of the key; useless on any other device.
    let key: Data
    /// Only present on sudo keys enrolled under the biometric-only policy.
    var sudoFingerprint: String?

    var account: String {
        [name, displayName].first { !$0.isEmpty } ?? "Passkey"
    }
}

/// What a browser on the shed asks its security key, this iPhone.
struct PasskeyQuestion: Equatable, Identifiable, Sendable {
    enum Kind: String, Sendable {
        /// Sign in to `site`, or save a new passkey for it.
        case get, make
        /// Asked by the browser on its own, answered without a word.
        case check
        /// The browser no longer waits.
        case gone
    }

    struct User: Decodable, Equatable, Sendable {
        let id: Data
        let name: String
        let displayName: String
    }

    let id: Int
    let kind: Kind
    var site = ""
    /// SHA-256 of the client data: the challenge and the page's origin.
    var hash = Data()
    /// `get`: the only ones accepted, unless empty. `make`: those the account has already.
    var credentials: [Data] = []
    var user: User?
}

/// Only the `id`: no passkey here.
struct PasskeyAnswer: Encodable, Equatable, Sendable {
    let t = "passkey"
    let id: Int
    var credential: Data?
    var authData: Data?
    var signature: Data?
    var user: Data?
    var excluded: Bool?
}

/// What gets signed. Built here from the site the person was shown, so a signature is good for that
/// site and no other.
enum AuthenticatorData {
    private static let present: UInt8 = 0x01, verified: UInt8 = 0x04, newCredential: UInt8 = 0x40

    static func signIn(site: String) -> Data {
        head(site: site, flags: present | verified)
    }

    /// `publicKey`: 04 ‖ x ‖ y.
    static func new(site: String, credential: Data, publicKey: Data) -> Data {
        let point = publicKey.dropFirst()
        var data = head(site: site, flags: present | verified | newCredential)
        data.append(Data(count: 16)) // No model id.
        data.append(contentsOf: [UInt8(credential.count >> 8), UInt8(credential.count & 0xff)])
        data.append(credential)
        // The key as COSE: EC2, ES256, P-256, x, y.
        data.append(contentsOf: [0xa5, 0x01, 0x02, 0x03, 0x26, 0x20, 0x01, 0x21, 0x58, 0x20])
        data.append(point.prefix(32))
        data.append(contentsOf: [0x22, 0x58, 0x20])
        data.append(point.suffix(32))
        return data
    }

    /// The signature counter stays 0: a copy of the key can't exist.
    private static func head(site: String, flags: UInt8) -> Data {
        Data(SHA256.hash(data: Data(site.utf8))) + [flags] + Data(count: 4)
    }
}

#if os(iOS)
/// Answers a question with a signature. Calls block while `keys` asks the person.
enum PasskeySigner {
    static func signIn(
        _ question: PasskeyQuestion, _ passkey: Passkey, _ keys: any PasskeyKeys, reason: String
    ) throws -> PasskeyAnswer {
        let data = AuthenticatorData.signIn(site: question.site)
        let signature = try keys.sign(data + question.hash, with: passkey.key, reason: reason)
        return PasskeyAnswer(
            id: question.id, credential: passkey.id, authData: data, signature: signature, user: passkey.user)
    }

    /// The new passkey still has to be saved.
    static func make(
        _ question: PasskeyQuestion, _ keys: any PasskeyKeys, reason: String
    ) throws -> (PasskeyAnswer, Passkey) {
        guard let user = question.user else { throw LAError(.invalidContext) }
        let (key, publicKey) = try keys.make()
        let id = SymmetricKey(size: .bits256).withUnsafeBytes { Data($0) }
        let data = AuthenticatorData.new(site: question.site, credential: id, publicKey: publicKey)
        let signature = try keys.sign(data + question.hash, with: key, reason: reason)
        var saved = Passkey(id: id, site: question.site, user: user.id, name: user.name, displayName: user.displayName, key: key)
        if saved.sudoHost != nil {
            saved.sudoFingerprint = SHA256.hash(data: publicKey.dropFirst()).map { String(format: "%02x", $0) }.joined()
        }
        return (PasskeyAnswer(id: question.id, credential: id, authData: data, signature: signature), saved)
    }

    /// The person closed the Face ID prompt, which needs no explanation.
    static func wasCancelled(_ error: Error) -> Bool {
        [LAError.userCancel, .appCancel, .systemCancel].contains((error as? LAError)?.code)
    }
}
#endif

/// Makes and uses the private keys. Calls block while Face ID or the passcode is asked.
protocol PasskeyKeys: Sendable {
    /// The new key as stored, and its public key (04 ‖ x ‖ y).
    func make() throws -> (key: Data, publicKey: Data)
    /// An ES256 signature (DER), after asking the person with `reason`.
    func sign(_ data: Data, with key: Data, reason: String) throws -> Data
}

struct EnclaveKeys: PasskeyKeys {
    var biometricsOnly = false

    #if targetEnvironment(simulator)
    // The simulator has no Secure Enclave that asks for Face ID.
    func make() throws -> (key: Data, publicKey: Data) {
        let key = P256.Signing.PrivateKey()
        return (key.rawRepresentation, key.publicKey.x963Representation)
    }

    func sign(_ data: Data, with key: Data, reason: String) throws -> Data {
        let done = DispatchSemaphore(value: 0)
        nonisolated(unsafe) var failure: Error?
        let context = LAContext()
        if biometricsOnly { context.localizedFallbackTitle = "" }
        context.evaluatePolicy(biometricsOnly ? .deviceOwnerAuthenticationWithBiometrics : .deviceOwnerAuthentication,
                               localizedReason: reason) { ok, error in
            failure = ok ? nil : error ?? LAError(.authenticationFailed)
            done.signal()
        }
        done.wait()
        if let failure { throw failure }
        return try P256.Signing.PrivateKey(rawRepresentation: key).signature(for: data).derRepresentation
    }
    #else
    func make() throws -> (key: Data, publicKey: Data) {
        var error: Unmanaged<CFError>?
        // Changing the enrolled biometrics invalidates a sudo key. Website passkeys keep passcode fallback.
        let check: SecAccessControlCreateFlags = biometricsOnly ? .biometryCurrentSet : .userPresence
        guard let access = SecAccessControlCreateWithFlags(
            nil, kSecAttrAccessibleWhenUnlockedThisDeviceOnly, [.privateKeyUsage, check], &error)
        else { throw error?.takeRetainedValue() ?? LAError(.invalidContext) as Error }
        let key = try SecureEnclave.P256.Signing.PrivateKey(accessControl: access)
        return (key.dataRepresentation, key.publicKey.x963Representation)
    }

    func sign(_ data: Data, with key: Data, reason: String) throws -> Data {
        let context = LAContext()
        context.localizedReason = reason
        if biometricsOnly { context.localizedFallbackTitle = "" }
        return try SecureEnclave.P256.Signing.PrivateKey(dataRepresentation: key, authenticationContext: context)
            .signature(for: data).derRepresentation
    }
    #endif
}
