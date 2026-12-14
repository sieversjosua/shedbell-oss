import XCTest
@testable import Shedbell

final class ApprovalTests: XCTestCase {
    let request = LoginApproval(site: "example.com", reason: "Test", accessRequestId: "request",
                                entryId: "entry", accessRequestReference: "opaque/+==")

    func testExtensionReceivesOnlyVersionAndUnchangedReference() async throws {
        let provider = try XCTUnwrap(request.extensionItem().attachments?.first)
        let type = "com.1password.access-request"
        XCTAssertTrue(provider.hasItemConformingToTypeIdentifier(type))
        let data: Data? = await withCheckedContinuation { continuation in
            provider.loadDataRepresentation(forTypeIdentifier: type) { data, _ in continuation.resume(returning: data) }
        }
        let object = try JSONSerialization.jsonObject(with: XCTUnwrap(data)) as? NSDictionary
        XCTAssertEqual(object, ["version": 1, "accessRequestReference": "opaque/+=="])
    }

    func testOnlyMatchingGrantIsAccepted() {
        let valid = """
        {"state":"resolved","path":"accounts/a/credential-broker-access-requests/request/status",
         "resolved":[{"reference":{"reference":"extra"}},{"entryId":"entry","reference":{"reference":"ok"}}]}
        """
        XCTAssertTrue(request.accepts(Data(valid.utf8)))
        for (from, to) in [("resolved","denied"), ("request/","other/"), ("entry\"","unrelated\""),
                           ("ok",""), ("{\"reference\":{\"reference\":\"extra\"}", "{\"entryId\":\"entry\",\"reference\":{\"reference\":\"extra\"}")] {
            XCTAssertFalse(request.accepts(Data(valid.replacingOccurrences(of: from, with: to).utf8)))
        }
    }
}

extension ApprovalTests {
    @MainActor
    func testNativeControllerAcceptsOnlyAnExplicitMatchingReturn() async throws {
        let received = expectation(description: "Matching grant returned from a provider")
        let activity = try OnePasswordActivity(request: request, item: request.extensionItem()) { outcome in
            guard case .confirmed = outcome else { XCTFail("Expected a grant"); return }
            received.fulfill()
        }
        let controller = activity.makeController()
        let provider = NSItemProvider()
        provider.registerDataRepresentation(for: LoginApproval.grantType) { completion in
            let grant = """
            {"state":"resolved","path":"accounts/a/credential-broker-access-requests/request/status",
             "resolved":[{"entryId":"entry","reference":{"reference":"granted"}}]}
            """
            completion(Data(grant.utf8), nil)
            return nil
        }
        let result = NSExtensionItem()
        result.attachments = [provider]
        controller.completionWithItemsHandler?(nil, true, [result], nil)
        await fulfillment(of: [received], timeout: 3)
    }
}
