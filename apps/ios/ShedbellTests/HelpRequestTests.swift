import XCTest
@testable import Shedbell

final class HelpRequestTests: XCTestCase {
    private func decode(_ json: String) throws -> HelpRequest {
        try JSONDecoder().decode(HelpRequest.self, from: Data(json.utf8))
    }

    /// A shed that lets requests run out says so; one from before that never does.
    func testExpired() throws {
        let expired = try decode(#"{"id":"r_1","status":"cancelled","reason":"Sign in","expired":true}"#)
        XCTAssertEqual(expired.status, .cancelled)
        XCTAssertTrue(expired.expired)
        XCTAssertFalse(try decode(#"{"id":"r_2","status":"cancelled","reason":"Sign in"}"#).expired)
    }

    /// Only sheds that know the field say it, and only while the screen is locked.
    func testScreenLocked() throws {
        XCTAssertTrue(try decode(#"{"id":"r_1","status":"pending","reason":"Sign in","screen_locked":true}"#).screenLocked)
        XCTAssertFalse(try decode(#"{"id":"r_1","status":"pending","reason":"Sign in"}"#).screenLocked)
    }
}
