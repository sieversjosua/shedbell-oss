import CryptoKit
import LocalAuthentication
import XCTest
@testable import Shedbell

/// Signs without asking anyone, unless told to refuse.
final class TestKeys: PasskeyKeys, @unchecked Sendable {
    var refusal: LAError.Code?
    private(set) var reasons: [String] = []

    func make() throws -> (key: Data, publicKey: Data) {
        let key = P256.Signing.PrivateKey()
        return (key.rawRepresentation, key.publicKey.x963Representation)
    }

    func sign(_ data: Data, with key: Data, reason: String) throws -> Data {
        reasons.append(reason)
        if let refusal { throw LAError(refusal) }
        return try P256.Signing.PrivateKey(rawRepresentation: key).signature(for: data).derRepresentation
    }
}

@MainActor
final class PasskeyTests: XCTestCase {
    private let store = PasskeyStore(service: "com.shedbell.passkeys.tests")
    private let keys = TestKeys()
    private var answers: [PasskeyAnswer] = []
    private var saved: [String] = []
    private lazy var prompt = PasskeyPrompt(
        store: store, keys: keys, send: { [unowned self] in answers.append($0) }, onSaved: { [unowned self] in saved.append($0) })
    private let clientHash = Data(repeating: 7, count: 32)

    override func tearDown() async throws {
        store.passkeys.forEach(store.remove)
    }

    private func question(
        _ kind: PasskeyQuestion.Kind, id: Int = 1, site: String = "github.com", credentials: [Data] = [], user: UInt8 = 1
    ) -> PasskeyQuestion {
        PasskeyQuestion(
            id: id, kind: kind, site: site, hash: clientHash, credentials: credentials,
            user: kind == .make ? .init(id: Data([user]), name: "octocat", displayName: "Mona") : nil)
    }

    private func save(site: String = "github.com", user: UInt8 = 1) async throws -> (Passkey, P256.Signing.PublicKey) {
        prompt.shedAsks(question(.make, site: site, user: user))
        await prompt.confirm()
        let data = try XCTUnwrap(answers.last?.authData)
        let key = try P256.Signing.PublicKey(x963Representation: [4] + data[97..<129] + data[132..<164])
        return (try XCTUnwrap(store.passkeys.first), key)
    }

    func testSavingThenSigningIn() async throws {
        let (passkey, key) = try await save()
        let made = try XCTUnwrap(answers.last), data = try XCTUnwrap(made.authData)
        XCTAssertEqual(data.count, 164)
        XCTAssertEqual(data.prefix(32), Data(SHA256.hash(data: Data("github.com".utf8))))
        XCTAssertEqual(data[32], 0x45, "present, verified, new credential")
        XCTAssertEqual(data[55..<87], passkey.id)
        XCTAssertTrue(key.isValidSignature(try .init(derRepresentation: try XCTUnwrap(made.signature)), for: data + clientHash))
        XCTAssertEqual(saved, ["github.com"])
        XCTAssertFalse(prompt.isShown)
        XCTAssertEqual(PasskeyStore(service: "com.shedbell.passkeys.tests").passkeys.map(\.id), [passkey.id], "survives a restart")

        prompt.shedAsks(question(.get, id: 2))
        XCTAssertTrue(prompt.isShown)
        await prompt.confirm(prompt.choices.first)
        let signed = try XCTUnwrap(answers.last), proof = try XCTUnwrap(signed.authData)
        XCTAssertEqual(signed.id, 2)
        XCTAssertEqual(signed.credential, passkey.id)
        XCTAssertEqual(signed.user, Data([1]))
        XCTAssertEqual(proof.count, 37)
        XCTAssertTrue(key.isValidSignature(try .init(derRepresentation: try XCTUnwrap(signed.signature)), for: proof + clientHash))
        XCTAssertEqual(keys.reasons, ["Save a passkey for github.com", "Sign in to github.com"])
    }

    func testOnlyTheSitesOwnPasskeysAreOffered() async throws {
        let (github, _) = try await save()
        _ = try await save(site: "gitlab.com")
        prompt.shedAsks(question(.get, id: 3))
        XCTAssertEqual(prompt.choices.map(\.id), [github.id])
        answers = []
        prompt.shedAsks(question(.get, id: 4, credentials: [Data([9])]))
        XCTAssertTrue(prompt.isMissing)
        XCTAssertFalse(prompt.isShown)
        XCTAssertEqual(answers, [PasskeyAnswer(id: 4)], "the shed learns there is none")
    }

    func testASessionNeverSignsForSudo() async throws {
        let id = Data([5])
        try store.save(Passkey(
            id: id, site: "sudo://shed", user: Data([1]), name: "alex", displayName: "alex", key: try keys.make().key))
        for (number, kind) in [PasskeyQuestion.Kind.get, .check, .make].enumerated() {
            prompt.shedAsks(question(kind, id: number, site: "sudo://shed", credentials: kind == .make ? [] : [id]))
            XCTAssertNil(prompt.question)
            XCTAssertFalse(prompt.isShown)
            await prompt.confirm(store.passkeys.first)
        }
        XCTAssertEqual(answers, [PasskeyAnswer(id: 0), PasskeyAnswer(id: 1)], "as if there were no key")
        XCTAssertTrue(keys.reasons.isEmpty)
        XCTAssertEqual(store.passkeys.map(\.id), [id])
    }

    func testSilentChecksShowNothing() async throws {
        let (passkey, _) = try await save()
        prompt.shedAsks(question(.check, id: 5, credentials: [passkey.id]))
        prompt.shedAsks(question(.check, id: 6, credentials: [Data([9])]))
        XCTAssertEqual(answers.suffix(2), [PasskeyAnswer(id: 5, credential: passkey.id), PasskeyAnswer(id: 6)])
        XCTAssertNil(prompt.question)
    }

    func testAnAccountHasOnePasskeyHere() async throws {
        let (first, _) = try await save()
        prompt.shedAsks(question(.make, id: 7, credentials: [first.id]))
        XCTAssertEqual(answers.last, PasskeyAnswer(id: 7, excluded: true))
        XCTAssertNil(prompt.question)
        let (second, _) = try await save()
        XCTAssertEqual(store.passkeys.map(\.id), [second.id])
        _ = try await save(user: 2)
        XCTAssertEqual(store.passkeys.count, 2)
    }

    func testRefusedFaceIDSavesAndSendsNothing() async throws {
        keys.refusal = .userCancel
        prompt.shedAsks(question(.make))
        await prompt.confirm()
        XCTAssertTrue(prompt.isShown && !prompt.isWorking && prompt.problem == nil)
        keys.refusal = .authenticationFailed
        await prompt.confirm()
        XCTAssertNotNil(prompt.problem)
        XCTAssertTrue(answers.isEmpty && store.passkeys.isEmpty)
    }

    func testAClosedPromptLeavesTheScreen() {
        prompt.shedAsks(question(.make))
        prompt.shedAsks(PasskeyQuestion(id: 9, kind: .gone))
        XCTAssertTrue(prompt.isShown)
        prompt.shedAsks(PasskeyQuestion(id: 1, kind: .gone))
        XCTAssertFalse(prompt.isShown)
    }

    func testTheSessionOffersPasskeysAndEndsWithThem() async throws {
        let shed = FakeShed("a", requests: [pending("r_1", at: 1)])
        let session = SessionController(route: SessionRoute(id: "r_1", shed: shed), shed: shed)
        shed.stream([.connected, .inputReady, .passkey(question(.make))])
        session.start()
        try await waitUntil { session.passkeys.isShown }
        XCTAssertEqual(shed.sent, [#"{"t":"passkeys"}"#])
        session.stop()
        XCTAssertFalse(session.passkeys.isShown)
    }

    private func waitUntil(timeout: TimeInterval = 5, _ condition: @MainActor () -> Bool) async throws {
        let deadline = Date().addingTimeInterval(timeout)
        while !condition() {
            guard Date() < deadline else { return XCTFail("timed out") }
            try await Task.sleep(for: .milliseconds(20))
        }
    }
}
