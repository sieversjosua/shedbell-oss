import XCTest
@testable import Shedbell

final class PairingLinkTests: XCTestCase {
    func testFullLink() throws {
        let link = try PairingLink(
            string: "shedbell://pair?v=1&host=mac-mini.tail1234.ts.net&ip=100.101.102.103&name=Mac%20mini&owner=alex%40example.com")
        XCTAssertEqual(link.host, "mac-mini.tail1234.ts.net")
        XCTAssertEqual(link.ip, "100.101.102.103")
        XCTAssertEqual(link.name, "Mac mini")
        XCTAssertEqual(link.owner, "alex@example.com")
        XCTAssertEqual(link.candidates, ["mac-mini.tail1234.ts.net", "100.101.102.103"])
    }

    func testHostIsNormalized() throws {
        let link = try PairingLink(string: "shedbell://pair?v=1&host=Mac-Mini.Tail1234.TS.net.&name=Shed")
        XCTAssertEqual(link.host, "mac-mini.tail1234.ts.net")
        XCTAssertNil(link.ip)
        XCTAssertEqual(link.candidates, ["mac-mini.tail1234.ts.net"])
    }

    func testIPOnlyAndDefaultName() throws {
        let link = try PairingLink(string: "shedbell://pair?v=1&ip=100.64.0.7")
        XCTAssertNil(link.host)
        XCTAssertEqual(link.name, "100.64.0.7")
        XCTAssertNil(link.owner)
    }

    func testNameFallsBackToFirstHostLabel() throws {
        let link = try PairingLink(string: "shedbell://pair?host=studio.tail1234.ts.net")
        XCTAssertEqual(link.name, "studio")
    }

    func testMissingVersionMeansV1AndSchemeIsCaseInsensitive() throws {
        XCTAssertNoThrow(try PairingLink(string: "SHEDBELL://PAIR?ip=100.64.0.7"))
    }

    func testAlternateForms() throws {
        XCTAssertEqual(try PairingLink(string: "shedbell:pair?ip=100.64.0.7").ip, "100.64.0.7")
        XCTAssertEqual(try PairingLink(string: "shedbell:///pair?ip=100.64.0.7").ip, "100.64.0.7")
        XCTAssertEqual(try PairingLink(string: "  shedbell://pair?ip=100.64.0.7\n").ip, "100.64.0.7")
    }

    func testUnknownParametersAreIgnoredAndFirstWins() throws {
        let link = try PairingLink(string: "shedbell://pair?v=1&ip=100.64.0.7&ip=100.64.0.8&future=yes")
        XCTAssertEqual(link.ip, "100.64.0.7")
    }

    func testSameAddressTwiceIsTriedOnce() throws {
        let link = PairingLink(host: "100.64.0.7", ip: "100.64.0.7", name: "x", owner: nil)
        XCTAssertEqual(link.candidates, ["100.64.0.7"])
    }

    func testNewerVersionAsksForUpdate() {
        XCTAssertThrowsError(try PairingLink(string: "shedbell://pair?v=2&ip=100.64.0.7")) { error in
            XCTAssertEqual(error as? PairingLink.ParseError, .unsupportedVersion)
        }
    }

    func testRejectsOtherCodes() {
        for text in [
            "https://example.com/pair?ip=100.64.0.7",
            "FIDO:/1234567890",
            "shedbell://open?ip=100.64.0.7",
            "shedbell://pair?v=zero&ip=100.64.0.7",
            "hello world",
            "",
        ] {
            XCTAssertThrowsError(try PairingLink(string: text), text) { error in
                XCTAssertEqual(error as? PairingLink.ParseError, .notPairing, text)
            }
        }
    }

    func testRequiresAUsableAddress() {
        for text in [
            "shedbell://pair?v=1&name=Shed",
            "shedbell://pair?v=1&ip=",
            "shedbell://pair?v=1&ip=300.1.2.3",
            "shedbell://pair?v=1&ip=fd7a:115c:a1e0::1", // the receive core is IPv4-only
            "shedbell://pair?v=1&host=bad%20host",
        ] {
            XCTAssertThrowsError(try PairingLink(string: text), text) { error in
                XCTAssertEqual(error as? PairingLink.ParseError, .missingAddress, text)
            }
        }
    }

    func testIPv4Check() {
        XCTAssertTrue(PairingLink.isIPv4("100.64.0.1"))
        XCTAssertTrue(PairingLink.isIPv4("0.0.0.0"))
        XCTAssertFalse(PairingLink.isIPv4("100.64.0"))
        XCTAssertFalse(PairingLink.isIPv4("100.64.0.256"))
        XCTAssertFalse(PairingLink.isIPv4("1.2.3.4.5"))
        XCTAssertFalse(PairingLink.isIPv4("a.b.c.d"))
        XCTAssertFalse(PairingLink.isIPv4("１.2.3.4")) // full-width digit
    }

    func testLongFieldsAreCapped() throws {
        let long = String(repeating: "n", count: 500)
        let link = try PairingLink(string: "shedbell://pair?ip=100.64.0.7&name=\(long)&owner=\(long)")
        XCTAssertEqual(link.name.count, 64)
        XCTAssertEqual(link.owner?.count, 128)
    }
}
