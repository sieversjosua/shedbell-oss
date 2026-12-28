import CryptoKit
import LocalAuthentication
import XCTest
@testable import Shedbell

@MainActor
final class SudoTests: XCTestCase {
    private let store = PasskeyStore(service: "com.shedbell.passkeys.sudo-tests")
    private let keys = TestKeys()
    private let shed = FakeShed("shed")
    private let clientHash = Data(repeating: 7, count: 32)

    override func tearDown() async throws {
        store.passkeys.forEach(store.remove)
    }

    private func decode(_ body: [String: Any]) throws -> SudoRequest {
        try JSONDecoder().decode(SudoRequest.self, from: JSONSerialization.data(withJSONObject: body))
    }

    private func setup(op: String = "make", site: String = "sudo://shed", user: String = "AQ==") throws -> SudoRequest {
        try decode(["question": [
            "t": "passkey", "id": 3, "op": op, "site": site, "hash": clientHash.base64EncodedString(),
            "credentials": [], "user": ["id": user, "name": "alex", "displayName": "alex"],
        ]])
    }

    private func statement(
        v: String = "1", host: String = "shed", argv: String = #"["pacman","-Syu"]"#,
        env: String = #","env":["PATH=/usr/bin"]"#
    ) -> String {
        #"{"v":\#(v),"host":"\#(host)","user":"alex","runas":"root","cwd":"/home/alex/é\/repo","#
            + #""command":"/usr/bin/pacman","argv":\#(argv)\#(env),"nonce":"AAAA","at":1766700000000}"#
    }

    private func approval(store: PasskeyStore? = nil) -> SudoApproval {
        SudoApproval(requestID: "r_su1", shed: shed, store: store ?? self.store, keys: keys)
    }

    private func setUpKey(user: String = "AQ==") async throws -> (Passkey, P256.Signing.PublicKey) {
        shed.sudo(try setup(user: user))
        let approval = approval()
        await approval.load()
        await approval.approve()
        XCTAssertTrue(approval.isAnswered)
        let data = try XCTUnwrap(shed.sudoAnswers.last?.authData)
        return (
            try XCTUnwrap(store.passkeys.first),
            try P256.Signing.PublicKey(x963Representation: [4] + data[97..<129] + data[132..<164]))
    }

    func testSetupSavesTheKeyAndTheStatementIsSignedWithIt() async throws {
        let (passkey, key) = try await setUpKey()
        XCTAssertEqual(passkey.site, "sudo://shed")
        let fingerprint = SHA256.hash(data: key.x963Representation.dropFirst()).map { String(format: "%02x", $0) }.joined()
        XCTAssertEqual(passkey.sudoFingerprint, fingerprint)
        let made = try XCTUnwrap(shed.sudoAnswers.last), data = try XCTUnwrap(made.authData)
        XCTAssertEqual(made.id, 3)
        XCTAssertEqual(made.credential, passkey.id)
        XCTAssertTrue(key.isValidSignature(try .init(derRepresentation: try XCTUnwrap(made.signature)), for: data + clientHash))

        let text = statement()
        let request = try decode(["statement": text])
        shed.sudo(request)
        let approval = approval(store: PasskeyStore(service: "com.shedbell.passkeys.sudo-tests"))
        await approval.load()
        XCTAssertEqual(approval.phase, .asking(request))
        await approval.approve()
        XCTAssertTrue(approval.isAnswered)
        let signed = try XCTUnwrap(shed.sudoAnswers.last), proof = try XCTUnwrap(signed.authData)
        XCTAssertEqual(signed.credential, passkey.id)
        XCTAssertNil(signed.user)
        XCTAssertEqual(proof, Data(SHA256.hash(data: Data("sudo://shed".utf8))) + [0x05] + Data(count: 4))
        XCTAssertTrue(key.isValidSignature(
            try .init(derRepresentation: try XCTUnwrap(signed.signature)),
            for: proof + Data(SHA256.hash(data: Data(text.utf8)))), "over the exact text received")
        XCTAssertEqual(keys.reasons, ["Save a key for sudo on shed", "Run sudo on shed"])
        XCTAssertTrue(shed.declined.isEmpty)
    }

    func testTheLatestKeyTheShedAcceptsSigns() async throws {
        let (old, _) = try await setUpKey()
        let (new, _) = try await setUpKey(user: "Ag==")
        for (body, expected) in [
            (["statement": statement()], new.id),
            (["statement": statement(), "credentials": [old.id.base64EncodedString()]], old.id),
        ] as [([String: Any], Data)] {
            shed.sudo(try decode(body))
            let approval = approval()
            await approval.load()
            await approval.approve()
            XCTAssertEqual(shed.sudoAnswers.last?.credential, expected)
        }
    }

    func testWithoutAKeyTheRequestStaysOpen() async throws {
        _ = try await setUpKey()
        shed.sudo(try decode(["statement": statement(host: "barn")]))
        let approval = approval()
        await approval.load()
        XCTAssertEqual(approval.phase, .missingKey(host: "barn"))
        await approval.approve()
        XCTAssertFalse(approval.isAnswered)
        XCTAssertTrue(shed.declined.isEmpty)
        XCTAssertEqual(shed.sudoAnswers.count, 1, "only the setup's answer")
        await approval.decline()
        XCTAssertTrue(approval.isAnswered)
        XCTAssertEqual(shed.declined, ["r_su1"])
    }

    func testARejectedSetupLeavesTheKeyInUse() async throws {
        let (passkey, _) = try await setUpKey()
        shed.sudo(try setup(user: "Ag=="))
        let approval = approval()
        await approval.load()
        shed.fail(with: .server(status: 422, message: nil))
        await approval.approve()
        XCTAssertFalse(approval.isAnswered)
        XCTAssertNotNil(approval.problem)
        XCTAssertEqual(store.passkeys.map(\.id), [passkey.id])
    }

    func testLostSetupReplyPreservesBothKeysAndTheNewKeyCanStillSign() async throws {
        let (old, _) = try await setUpKey()
        shed.sudo(try setup())
        let saving = approval()
        await saving.load()
        shed.fail(with: .unreachable)
        await saving.approve()
        guard case .saved(_, let fingerprint) = saving.phase else { return XCTFail("No fingerprint") }
        XCTAssertNotNil(saving.problem)
        let new = try XCTUnwrap(store.passkeys.first)
        XCTAssertEqual(fingerprint, new.sudoFingerprint)
        XCTAssertEqual(store.passkeys.map(\.id), [new.id, old.id])
        shed.fail(with: nil)
        shed.sudo(try decode(["statement": statement(), "credentials": [new.id.base64EncodedString()]]))
        let signing = approval(store: PasskeyStore(service: "com.shedbell.passkeys.sudo-tests"))
        await signing.load()
        await signing.approve()
        XCTAssertEqual(shed.sudoAnswers.last?.credential, new.id)
    }

    func testSudoRequiresTheRightAccountAndABiometricKey() async throws {
        let (key, _) = try await setUpKey()
        let other = statement().replacingOccurrences(of: "alex", with: "sam")
        for text in [other, statement()] {
            if text == statement() {
                store.remove(key)
                var legacy = key
                legacy.sudoFingerprint = nil
                try store.save(legacy)
            }
            shed.sudo(try decode(["statement": text]))
            let approval = approval()
            await approval.load()
            XCTAssertEqual(approval.phase, .missingKey(host: "shed"))
            await approval.approve()
            XCTAssertEqual(shed.sudoAnswers.count, 1)
        }
    }

    func testRefusedFaceIDAnswersNothing() async throws {
        keys.refusal = .userCancel
        shed.sudo(try setup())
        let approval = approval()
        await approval.load()
        await approval.approve()
        XCTAssertNil(approval.problem)
        XCTAssertFalse(approval.isAnswered || approval.isWorking)
        XCTAssertTrue(shed.sudoAnswers.isEmpty && store.passkeys.isEmpty)
    }

    func testAClosedRequestSaysSo() async throws {
        _ = try await setUpKey()
        shed.sudo(try decode(["statement": statement()]))
        let approval = approval()
        await approval.load()
        shed.fail(with: .server(status: 410, message: nil))
        await approval.approve()
        XCTAssertEqual(approval.phase, .closed)
        XCTAssertFalse(approval.isAnswered)
    }

    /// Opened from a push before the phone's network is up: no Try Again, and nothing is answered
    /// before the tap and Face ID.
    func testTheCommandShowsOnceTheShedIsBack() async throws {
        _ = try await setUpKey()
        let away = FakeShed("shed", failure: .unreachable)
        let approval = SudoApproval(requestID: "r_su1", shed: away, store: store, keys: keys)
        let loading = Task { await approval.load() }
        try await Task.sleep(for: .milliseconds(200))
        XCTAssertEqual(approval.phase, .loading)
        XCTAssertNil(approval.problem)
        away.sudo(try decode(["statement": statement()]))
        away.fail(with: nil)
        await loading.value
        guard case .asking = approval.phase else { return XCTFail("\(approval.phase)") }
        XCTAssertNil(approval.problem)
        XCTAssertFalse(approval.isAnswered || approval.isWorking)
        XCTAssertTrue(away.sudoAnswers.isEmpty && away.declined.isEmpty)
        keys.refusal = .userCancel
        await approval.approve()
        XCTAssertFalse(approval.isAnswered)
        XCTAssertTrue(away.sudoAnswers.isEmpty, "the tap alone is not enough")
        keys.refusal = nil
        await approval.approve()
        XCTAssertTrue(approval.isAnswered)
        XCTAssertEqual(away.sudoAnswers.count, 1)
    }

    /// Answered elsewhere or expired while the phone was offline.
    func testARequestClosedMeanwhileSaysSoAndStopsWaiting() async throws {
        for error in [ShedError.server(status: 410, message: nil), .notFound] {
            let away = FakeShed("shed", failure: .unreachable)
            let approval = SudoApproval(requestID: "r_su1", shed: away, store: store, keys: keys)
            let loading = Task { await approval.load() }
            try await Task.sleep(for: .milliseconds(200))
            XCTAssertEqual(approval.phase, .loading)
            away.fail(with: error)
            await loading.value
            XCTAssertEqual(approval.phase, .closed)
            let asked = away.lookups
            try await Task.sleep(for: ShedWatch.interval + .milliseconds(200))
            XCTAssertEqual(away.lookups, asked)
            XCTAssertTrue(away.sudoAnswers.isEmpty)
        }
    }

    func testRefusesWhatItCannotShow() throws {
        for text in [
            "", "sudo id", statement(v: "2"), statement(v: #""1""#), statement(host: ""), statement(argv: "[]"),
            statement().replacingOccurrences(of: "alex", with: ""),
            statement(argv: #"["rm",1]"#), statement(argv: #"["rm",null]"#), statement(argv: #""rm""#),
            statement(env: ""), statement(env: #","env":null"#), statement(env: #","env":"A=b""#),
            statement(env: #","env":["A=b",1]"#), statement(env: #","env":{"A":"b"}"#),
            statement(env: #","env":[],"chroot":"/tmp""#),
        ] {
            XCTAssertThrowsError(try decode(["statement": text]), text)
        }
        XCTAssertThrowsError(try setup(op: "get"), "a signature without a command on screen")
        XCTAssertThrowsError(try setup(site: "github.com"))
        XCTAssertThrowsError(try setup(site: "pam://shed"))
        XCTAssertThrowsError(try decode([:]))
    }

    func testTheCommandReadsAsItRuns() throws {
        let argv = #"["sh","-c","echo 'a b'; id","","--x=1","$HOME","a\u202eb\nc\u00a0é\u3164"]"#
        XCTAssertEqual(
            try SudoStatement(statement(argv: argv)).commandLine,
            #"sh -c 'echo '\''a b'\''; id' '' --x=1 '$HOME' 'a\u{202e}b\u{a}c\u{a0}é\u{3164}'"#)
    }

    /// Signed by the Rust plugin's tests: both sides must agree on every byte.
    func testAgreesWithThePluginOnWhatIsSigned() throws {
        let text = #"{"v":1,"host":"shed","user":"alex","runas":"root","cwd":"/home/alex/repo","command":"/usr/bin/pacman","argv":["pacman","-S","pam-u2f"],"env":["PATH=/usr/local/sbin:/usr/local/bin:/usr/bin"],"nonce":"IiIiIiIiIiIiIiIiIiIiIiIiIiIiIiIiIiIiIiIiIiI=","at":1798240000000}"#
        let authData = try XCTUnwrap(Data(base64Encoded: "Ktg+yh/BpHIsgcglzV8Ap6dcc5bBK6QVLxyxLxlXBf0FAAAAAA=="))
        let publicKey = try XCTUnwrap(Data(base64Encoded: "BHE1+k/ZOgnc6Yu/aBtL/PUOfA1jVOYq+wv/KjQpYXhl7UwfAt25Aj7lalV+UV1qncZsEfIglg3llDNN9Yh3ZyQ="))
        let signature = try XCTUnwrap(Data(base64Encoded: "MEYCIQD/pjl9/gi+/c+5gWoXMvKRJJ3cSPQhnnfNW2XUCUp7TQIhAKotfrSQda6ioJR/ycBmcP35FQYx7iMjNBeem6AASlHC"))

        guard case .command(let statement, _) = try decode(["statement": text]) else { return XCTFail("not a command") }
        XCTAssertEqual(statement.commandLine, "pacman -S pam-u2f")
        XCTAssertEqual(statement.user, "alex")
        XCTAssertEqual(statement.runas, "root")
        XCTAssertEqual(statement.site, "sudo://shed")

        let signed = AuthenticatorData.signIn(site: "sudo://" + statement.host) + statement.hash
        XCTAssertEqual(signed, authData + Data(SHA256.hash(data: Data(text.utf8))))
        let key = try P256.Signing.PublicKey(x963Representation: publicKey)
        XCTAssertTrue(key.isValidSignature(try .init(derRepresentation: signature), for: signed))
    }

    func testTheEnvironmentIsRead() throws {
        XCTAssertEqual(try SudoStatement(statement()).env, ["PATH=/usr/bin"])
        XCTAssertEqual(try SudoStatement(statement(env: #","env":[]"#)).env, [])
    }

    func testABackslashIsNotAHiddenCharacter() throws {
        let argv = #"["a\\b","\\u{a}","\n","it's"]"#
        XCTAssertEqual(
            try SudoStatement(statement(argv: argv)).commandLine, #"'a\\b' '\\u{a}' '\u{a}' 'it'\''s'"#)
        XCTAssertEqual(#"a\u{a}b"#.withVisibleControls, #"a\\u{a}b"#)
        XCTAssertEqual("a\nb".withVisibleControls, #"a\u{a}b"#)
    }

    func testVariablesThatLoadCodeAreFlagged() {
        for text in [
            "LD_PRELOAD=/tmp/x.so", "PYTHONPATH=/tmp", "PERL5OPT=-Mx", "RUBYLIB=/tmp", "NODE_OPTIONS=-r x", "ENV=x",
            "GIT_SSH_COMMAND=x", "HOME=/home/alex/.cache/h", "SHELL=/tmp/sh", "TERMINFO_DIRS=/tmp", "PAGER=/tmp/p",
            "PATH=/home/alex/bin:/usr/bin", "PATH=/usr/bin:", "PATH=", "PATH=.:/usr/bin", "PATH=/usr/bin/../../tmp",
            "BASH_FUNC_ls%%=() { x; }", "GLIBC_TUNABLES=glibc.x=1", "JAVA_TOOL_OPTIONS=-javaagent:/tmp/a.jar",
            "LC_ALL=/home/alex/locale", "LANG=../x",
        ] {
            XCTAssertTrue(SudoStatement.Variable(text).loadsCode, text)
        }
        for text in [
            "PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin", "FOO=LD_PRELOAD=x", "OLD_LD_X=1",
            "HOMEPAGE=x", "TZ=UTC", "LANG=en_US.UTF-8", "LC_ALL=C",
        ] {
            XCTAssertFalse(SudoStatement.Variable(text).loadsCode, text)
        }
    }

    func testRightToLeftLettersDoNotReorderTheCommand() {
        for text in ["rm /\u{5D0}\u{5D1}/12/etc", "\u{627}\u{628} 1/2 -rf \u{62A} /3"] {
            let shown = VerbatimText(text: text, style: .body, weight: .medium, color: .black)
            let view = UITextView(frame: CGRect(x: 0, y: 0, width: 2000, height: 100))
            func places(_ string: NSAttributedString) -> [CGFloat] {
                view.attributedText = string
                view.layoutIfNeeded()
                return (0...text.utf16.count).compactMap { offset in
                    view.position(from: view.beginningOfDocument, offset: offset).map { view.caretRect(for: $0).minX }
                }
            }
            let ordered = places(shown.attributedText)
            XCTAssertEqual(ordered.count, text.utf16.count + 1)
            XCTAssertTrue(zip(ordered, ordered.dropFirst()).allSatisfy(<), "\(ordered)")
            let plain = places(NSAttributedString(string: text, attributes: [.font: UIFont.systemFont(ofSize: 17)]))
            XCTAssertFalse(zip(plain, plain.dropFirst()).allSatisfy(<), "the check would notice")
        }
    }

    func testItNeverConnectsToAWindow() {
        let model = AppModel(store: ShedStore(inMemory: [PairedShed(host: "shed", name: "shed", owner: nil, pairedAt: Date())])) { [shed] _ in shed }
        model.openSession(requestID: "r_su1")
        XCTAssertEqual(model.activeSession?.id, "r_su1")
        XCTAssertEqual(shed.lookups, 0)
        XCTAssertEqual(shed.opens, 0)
        XCTAssertTrue(SudoView.shows("r_su1"))
        XCTAssertFalse(ApprovalView.shows("r_su1"))
    }
}
