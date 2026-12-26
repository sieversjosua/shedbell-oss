import Foundation
import Observation
import OSLog
import Security

/// The passkeys on this iPhone, in its keychain: not in backups, not in iCloud.
@MainActor
@Observable
final class PasskeyStore {
    static let shared = PasskeyStore()

    private(set) var passkeys: [Passkey] = []

    private let service: String
    private static let log = Logger(subsystem: "com.shedbell.app", category: "passkeys")

    init(service: String = "com.shedbell.passkeys") {
        self.service = service
        passkeys = load()
    }

    /// The passkeys for `site`, latest first; only those in `credentials` if the site named any.
    func passkeys(for site: String, among credentials: [Data] = []) -> [Passkey] {
        passkeys.filter { $0.site == site && (credentials.isEmpty || credentials.contains($0.id)) }
    }

    /// Replaces a website account's older passkey. Only root can retire a sudo key on the shed.
    func save(_ passkey: Passkey) throws {
        var item = query(passkey.id)
        item[kSecValueData] = try JSONEncoder().encode(passkey)
        item[kSecAttrAccessible] = kSecAttrAccessibleWhenUnlockedThisDeviceOnly
        let status = SecItemAdd(item as CFDictionary, nil)
        guard status == errSecSuccess else {
            throw NSError(domain: NSOSStatusErrorDomain, code: Int(status))
        }
        if passkey.sudoHost == nil {
            for old in passkeys where old.site == passkey.site && old.user == passkey.user { remove(old) }
        }
        passkeys.insert(passkey, at: 0)
    }

    func remove(_ passkey: Passkey) {
        let status = SecItemDelete(query(passkey.id) as CFDictionary)
        guard status == errSecSuccess || status == errSecItemNotFound else {
            return Self.log.error("couldn't delete a passkey: \(status)")
        }
        passkeys.removeAll { $0.id == passkey.id }
    }

    private func query(_ id: Data) -> [CFString: Any] {
        [kSecClass: kSecClassGenericPassword, kSecAttrService: service, kSecAttrAccount: id.base64EncodedString()]
    }

    private func load() -> [Passkey] {
        let query: [CFString: Any] = [
            kSecClass: kSecClassGenericPassword, kSecAttrService: service,
            kSecMatchLimit: kSecMatchLimitAll, kSecReturnData: true,
        ]
        var found: CFTypeRef?
        let status = SecItemCopyMatching(query as CFDictionary, &found)
        if status != errSecSuccess, status != errSecItemNotFound { Self.log.error("couldn't read the passkeys: \(status)") }
        return (found as? [Data] ?? [])
            .compactMap { try? JSONDecoder().decode(Passkey.self, from: $0) }
            .sorted { $0.created > $1.created }
    }
}
