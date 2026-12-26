import CryptoKit
import Foundation
import Observation
import OSLog

/// What sudo is about to run, written down by its plugin on the shed (docs/protocol.md, "Sudo with
/// Face ID"). Only what is read out of `text` is shown, and exactly `text` gets signed.
struct SudoStatement: Equatable, Sendable {
    let text: String
    let host: String
    let user: String
    let runas: String
    let cwd: String
    /// The program sudo found, which `argv[0]` only names.
    let program: String
    let argv: [String]
    /// `NAME=value`: what the command gets from its caller beyond the usual.
    let env: [String]

    private struct Fields: Decodable {
        let v: Int
        let host, user, runas, cwd, command: String
        let argv, env: [String]
        let nonce: String
        let at: Double

        private enum CodingKeys: String, CodingKey, CaseIterable {
            case v, host, user, runas, cwd, command, argv, env, nonce, at
        }

        private struct AnyKey: CodingKey {
            let stringValue: String
            var intValue: Int? { nil }
            init(stringValue: String) { self.stringValue = stringValue }
            init?(intValue: Int) { nil }
        }

        init(from decoder: Decoder) throws {
            // A field this app can't show must not be signed unseen.
            let names = try decoder.container(keyedBy: AnyKey.self).allKeys.map(\.stringValue)
            guard Set(names) == Set(CodingKeys.allCases.map(\.rawValue)) else { throw ShedError.badResponse }
            let c = try decoder.container(keyedBy: CodingKeys.self)
            v = try c.decode(Int.self, forKey: .v)
            host = try c.decode(String.self, forKey: .host)
            user = try c.decode(String.self, forKey: .user)
            runas = try c.decode(String.self, forKey: .runas)
            cwd = try c.decode(String.self, forKey: .cwd)
            command = try c.decode(String.self, forKey: .command)
            argv = try c.decode([String].self, forKey: .argv)
            env = try c.decode([String].self, forKey: .env)
            nonce = try c.decode(String.self, forKey: .nonce)
            at = try c.decode(Double.self, forKey: .at)
        }
    }

    init(_ text: String) throws {
        let fields = try JSONDecoder().decode(Fields.self, from: Data(text.utf8))
        guard fields.v == 1, !fields.argv.isEmpty,
              ![fields.host, fields.user, fields.runas, fields.command, fields.nonce].contains("")
        else { throw ShedError.badResponse }
        self.text = text
        host = fields.host
        user = fields.user
        runas = fields.runas
        cwd = fields.cwd
        program = fields.command
        argv = fields.argv
        env = fields.env
    }

    var site: String { String.sudoScheme + host }
    /// Made here, never taken from the shed.
    var hash: Data { Data(SHA256.hash(data: Data(text.utf8))) }
    /// One line of the environment.
    struct Variable: Equatable, Sendable {
        let text: String
        /// It can make the command, run as root, load code from somewhere else.
        let loadsCode: Bool

        init(_ text: String) {
            self.text = text
            let parts = text.split(separator: "=", maxSplits: 1, omittingEmptySubsequences: false).map(String.init)
            let name = parts[0]
            loadsCode = if name == "PATH" {
                // An empty entry is the current folder.
                !(parts.dropFirst().first ?? "").components(separatedBy: ":").allSatisfy(Self.systemFolders.contains)
            } else if name == "LANG" || name == "LANGUAGE" || name.hasPrefix("LC_") {
                // A locale named by path loads that file; the shed lists these only then.
                (parts.dropFirst().first ?? "").contains("/")
            } else {
                Self.names.contains(name) || Self.prefixes.contains(where: name.hasPrefix)
            }
        }

        private static let systemFolders: Set = [
            "/usr/local/sbin", "/usr/local/bin", "/usr/sbin", "/usr/bin", "/sbin", "/bin",
        ]
        private static let prefixes = ["LD_", "PYTHON", "RUBY", "GIT_", "TERMINFO", "BASH_FUNC_"]
        private static let names: Set = [
            "PERL5LIB", "PERL5OPT", "PERLLIB", "NODE_OPTIONS", "NODE_PATH", "BASH_ENV", "ENV", "HOME", "SHELL",
            "XDG_CONFIG_HOME", "XDG_DATA_HOME", "XDG_DATA_DIRS", "GCONV_PATH", "LOCPATH",
            "MANPAGER", "PAGER", "EDITOR", "VISUAL", "GLIBC_TUNABLES", "JAVA_TOOL_OPTIONS", "JDK_JAVA_OPTIONS",
            "_JAVA_OPTIONS",
        ]
    }

    var variables: [Variable] { env.map(Variable.init) }
    /// As it would be typed. Quoted last: the backslashes of the quoting are not the argument's.
    var commandLine: String { argv.map(\.withVisibleControls.shellQuoted).joined(separator: " ") }
}

/// A command that waits for approval, or the one-time setup of this iPhone's key for it.
enum SudoRequest: Decodable, Equatable, Sendable {
    /// `credentials`: the keys the shed accepts, if it says so.
    case command(SudoStatement, credentials: [Data] = [])
    case setup(PasskeyQuestion)

    private enum CodingKeys: String, CodingKey {
        case statement, credentials, question
    }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        if let text = try c.decodeIfPresent(String.self, forKey: .statement) {
            self = .command(
                try SudoStatement(text), credentials: try c.decodeIfPresent([Data].self, forKey: .credentials) ?? [])
        } else {
            let question = try c.decode(PasskeyQuestion.self, forKey: .question)
            guard question.kind == .make, question.site.sudoHost != nil, question.hash.count == 32,
                  question.credentials.isEmpty, let user = question.user, !user.id.isEmpty, !user.name.isEmpty else {
                throw ShedError.badResponse
            }
            self = .setup(question)
        }
    }

    /// For the screen.
    var host: String {
        switch self {
        case .command(let statement, _): statement.host.withVisibleControls
        case .setup(let question): question.site.sudoHost ?? ""
        }
    }
}

extension PasskeyQuestion: Decodable {
    private enum CodingKeys: String, CodingKey {
        case id, op, site, hash, credentials, user
    }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        let op = try c.decode(String.self, forKey: .op)
        guard let kind = Kind(rawValue: op) else {
            throw DecodingError.dataCorruptedError(forKey: .op, in: c, debugDescription: "unknown op")
        }
        self.init(
            id: try c.decode(Int.self, forKey: .id), kind: kind, site: try c.decode(String.self, forKey: .site),
            hash: try c.decode(Data.self, forKey: .hash),
            credentials: try c.decodeIfPresent([Data].self, forKey: .credentials) ?? [],
            user: try c.decodeIfPresent(User.self, forKey: .user))
    }
}

extension Passkey {
    /// Set for the key that allows sudo on a shed.
    var sudoHost: String? { site.sudoHost }
}

extension String {
    fileprivate static let sudoScheme = "sudo://"

    /// `shed` for `sudo://shed`.
    fileprivate var sudoHost: String? {
        guard hasPrefix(Self.sudoScheme), count > Self.sudoScheme.count else { return nil }
        return String(dropFirst(Self.sudoScheme.count)).withVisibleControls
    }

    fileprivate var shellQuoted: String {
        let plain = !isEmpty && unicodeScalars.allSatisfy {
            $0.isASCII && ($0.properties.isAlphabetic || $0.properties.numericType != nil || "_@%+=:,./-".unicodeScalars.contains($0))
        }
        return plain ? self : "'" + replacingOccurrences(of: "'", with: #"'\''"#) + "'"
    }

    /// Line breaks, invisible characters, odd spaces and text direction overrides spelled out as
    /// `\u{…}`, and a backslash as two: the text can't look like something else.
    var withVisibleControls: String {
        unicodeScalars.reduce(into: "") { text, scalar in
            let hidden = switch scalar.properties.generalCategory {
            case .control, .format, .lineSeparator, .paragraphSeparator: true
            case .spaceSeparator: scalar != " "
            default: scalar.properties.isDefaultIgnorableCodePoint
            }
            if scalar == "\\" {
                text += #"\\"#
            } else if hidden {
                text += "\\u{\(String(scalar.value, radix: 16))}"
            } else {
                text.unicodeScalars.append(scalar)
            }
        }
    }
}

/// Loads the sudo request, asks for Face ID and answers the shed.
@MainActor
@Observable
final class SudoApproval {
    enum Phase: Equatable {
        case loading
        /// Couldn't be loaded; `problem` says why.
        case failed
        case asking(SudoRequest)
        case saved(host: String, fingerprint: String)
        /// This iPhone holds no key for the host, so only another one can approve.
        case missingKey(host: String)
        case closed
    }

    private(set) var phase = Phase.loading
    private(set) var isWorking = false
    private(set) var problem: String?
    /// The shed has its answer.
    private(set) var isAnswered = false

    private let requestID: String
    private let shed: any ShedService
    private let store: PasskeyStore
    private let keys: any PasskeyKeys
    private let watch: ShedWatch
    private static let log = Logger(subsystem: "com.shedbell.app", category: "sudo")

    init(requestID: String, shed: any ShedService, store: PasskeyStore,
         keys: any PasskeyKeys = EnclaveKeys(biometricsOnly: true), watch: ShedWatch = ShedWatch()) {
        self.requestID = requestID
        self.shed = shed
        self.store = store
        self.keys = keys
        self.watch = watch
    }

    /// Goes on when the shed is back, also after it said that the shed can't be reached.
    func load() async {
        phase = .loading
        problem = nil
        do {
            let request = try await watch.load(requestID, from: shed) { self.notLoaded($0) } _: {
                try await self.shed.sudo(requestID: self.requestID)
            }
            problem = nil
            if case .command(let statement, let credentials) = request, key(for: statement, credentials) == nil {
                phase = .missingKey(host: request.host)
            } else {
                phase = .asking(request)
            }
        } catch is CancellationError {
        } catch {
            notLoaded(error)
        }
    }

    private func notLoaded(_ error: Error) {
        failed(error)
        if phase == .loading { phase = .failed }
    }

    /// The person agreed: Face ID, then the signature goes to the shed.
    func approve() async {
        guard case .asking(let request) = phase, !isWorking else { return }
        isWorking = true
        problem = nil
        defer { isWorking = false }
        let host = request.host, keys = keys
        do {
            switch request {
            case .setup(let question):
                let (answer, new) = try await Task.detached {
                    try PasskeySigner.make(question, keys, reason: "Save a key for sudo on \(host)")
                }.value
                guard let fingerprint = new.sudoFingerprint else { throw ShedError.badResponse }
                try store.save(new)
                do {
                    try await shed.answerSudo(requestID: requestID, answer)
                } catch {
                    switch error as? ShedError {
                    case .forbidden, .server(status: 422, _):
                        store.remove(new)
                        throw error
                    default: break
                    }
                    // The shed may have received the key and lost the reply. Never delete a key it may use.
                    phase = .saved(host: host, fingerprint: fingerprint)
                    problem = "Delivery unconfirmed. If the shed didn’t print this fingerprint, run setup again."
                    return
                }
                phase = .saved(host: host, fingerprint: fingerprint)
            case .command(let statement, let credentials):
                guard let passkey = key(for: statement, credentials) else { return phase = .missingKey(host: host) }
                let question = PasskeyQuestion(id: 0, kind: .get, site: statement.site, hash: statement.hash)
                var answer = try await Task.detached {
                    try PasskeySigner.signIn(question, passkey, keys, reason: "Run sudo on \(host)")
                }.value
                answer.user = nil
                try await shed.answerSudo(requestID: requestID, answer)
            }
            isAnswered = true
        } catch {
            failed(error)
        }
    }

    func decline() async {
        guard !isWorking else { return }
        isWorking = true
        problem = nil
        defer { isWorking = false }
        do {
            try await shed.decline(requestID: requestID, note: nil)
            isAnswered = true
        } catch {
            failed(error)
        }
    }

    /// The latest one the shed accepts.
    private func key(for statement: SudoStatement, _ credentials: [Data]) -> Passkey? {
        // Earlier development builds allowed the device passcode for sudo. Re-enroll those keys.
        store.passkeys(for: statement.site, among: credentials).first {
            $0.sudoFingerprint != nil && $0.name == statement.user
        }
    }

    private func failed(_ error: Error) {
        Self.log.error("sudo: \(error.localizedDescription, privacy: .public)")
        if Self.isClosed(error) {
            phase = .closed
        } else if let error = error as? ShedError {
            problem = error.localizedDescription
        } else if !PasskeySigner.wasCancelled(error) {
            problem = "That didn’t work. Try again."
        }
    }

    private static func isClosed(_ error: Error) -> Bool {
        switch error as? ShedError {
        case .notFound, .server(status: 410, _), .server(status: 409, _): true
        default: false
        }
    }
}
