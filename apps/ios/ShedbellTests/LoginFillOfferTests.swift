import XCTest
@testable import Shedbell

@MainActor
final class LoginFillOfferTests: XCTestCase {
    private func focus(_ field: ShedFocus.Field?, _ site: String? = "account.mirakl.net") -> ShedFocus {
        ShedFocus(field: field, site: site)
    }

    func testMacAutofillRequiresApprovalAndSendsOnlyTheTarget() async throws {
        var sent = [InputEvent]()
        let fill = LoginFill { sent.append($0) }
        let target = AutofillTarget(site: "login.example.com", window: 42)
        try await fill.requestOnePassword(target) { _, _ in XCTFail("No Mac offer"); return true }
        fill.shedFocusChanged(ShedFocus(onePassword: target))
        try await fill.requestOnePassword(target) { _, _ in false }
        XCTAssertTrue(sent.isEmpty)
        try await fill.requestOnePassword(target) { _, reason in
            XCTAssertTrue(reason.contains(target.site))
            try await fill.requestOnePassword(target) { _, _ in XCTFail("Duplicate prompt"); return true }
            return true
        }
        XCTAssertEqual(sent.count, 1)
        let json = try XCTUnwrap(sent.first?.json)
        let actual = try JSONSerialization.jsonObject(with: Data(json.utf8)) as? NSDictionary
        XCTAssertEqual(actual, ["t": "onepassword", "target": ["site": "login.example.com", "window": 42]])
    }

    func testStaleMacApprovalCannotSurvivePageChangeOrReconnect() async throws {
        let fill = LoginFill { _ in XCTFail("Sent an obsolete approval") }
        let target = AutofillTarget(site: "login.example.com", window: 42)
        let original = ShedFocus(field: .password, site: target.site, onePassword: target)
        fill.shedFocusChanged(original)
        try await fill.requestOnePassword(target) { _, _ in
            fill.shedFocusChanged(ShedFocus(onePassword: AutofillTarget(site: target.site, window: 23)))
            fill.shedFocusChanged(original)
            return true
        }
        try await fill.requestOnePassword(target) { _, _ in
            fill.reset()
            fill.shedFocusChanged(original)
            return true
        }
        XCTAssertEqual(fill.offer, .pickLogin(site: target.site, field: .password))
    }

    func testPhoneLoginUsesTheVerifiedTargetEvenWhenMacAutofillIsAvailable() throws {
        var sent = [InputEvent]()
        let fill = LoginFill { sent.append($0) }
        let target = AutofillTarget(site: "login.example.com", window: 42)
        fill.shedFocusChanged(ShedFocus(field: .text, site: target.site, loginTarget: target, onePassword: target))
        fill.start()
        let choice = try XCTUnwrap(fill.picker)
        XCTAssertEqual(choice.address.host, target.site)
        fill.picked(choice, username: "alex", password: "example")
        fill.picked(choice, username: "alex", password: "example")
        XCTAssertEqual(sent.count, 1)
        let json = try XCTUnwrap(sent.first?.json)
        let actual = try JSONSerialization.jsonObject(with: Data(json.utf8)) as? NSDictionary
        XCTAssertEqual(actual, ["t": "login", "user": "alex", "s": "example",
                                "target": ["site": target.site, "window": 42]])
        fill.shedFilled(password: false)
        fill.shedFocusChanged(ShedFocus(field: .password, site: target.site, loginTarget: target))
        XCTAssertEqual(fill.offer, .typePassword(site: target.site))
        fill.start()
        guard case .login("", "example", target)? = sent.last else { return XCTFail("Unbound password") }
    }

    func testStalePhoneChoiceCannotFillAfterCancelFieldSwitchWindowChangeOrReconnect() throws {
        let fill = LoginFill { _ in XCTFail("Sent a stale login") }
        let target = AutofillTarget(site: "login.example.com", window: 42)
        let original = ShedFocus(field: .password, site: target.site, loginTarget: target)
        fill.shedFocusChanged(original)
        for change in [
            { fill.cancelPicker() },
            { fill.shedFocusChanged(ShedFocus(field: .text, site: target.site, loginTarget: target)) },
            { fill.shedFocusChanged(ShedFocus(field: .password, site: target.site,
                                             loginTarget: AutofillTarget(site: target.site, window: 22))) },
            { fill.reset() },
        ] {
            fill.start()
            let old = try XCTUnwrap(fill.picker)
            change()
            XCTAssertNil(fill.picker)
            fill.shedFocusChanged(original)
            fill.start()
            fill.picked(old, username: "alex", password: "example")
            XCTAssertNotNil(fill.picker)
            fill.cancelPicker()
        }
    }

    func testAddressKeepsTheFullHost() {
        XCTAssertEqual(
            SiteFormSheet.address(forSite: "Account.Mirakl.net")?.absoluteString, "https://account.mirakl.net/")
    }

    func testAddressRefusesAnythingButAHostName() {
        for site in ["", "evil.com/path", "evil.com:8443", "user@evil.com", "[::1]", "evil.com#x", "a b.com"] {
            XCTAssertNil(SiteFormSheet.address(forSite: site), site)
        }
    }

    func testTextFieldOffersALoginBeforeAnyPassword() {
        let fill = LoginFill { _ in }
        fill.shedFocusChanged(focus(.text))
        XCTAssertEqual(fill.offer, .pickLogin(site: "account.mirakl.net", field: .text))
    }

    func testTextFieldAfterAPasswordOffersTheCode() {
        let fill = LoginFill { _ in }
        fill.shedFocusChanged(focus(.text))
        fill.shedFilled(password: true)
        fill.shedFocusChanged(focus(.text))
        XCTAssertEqual(fill.offer, .enterCode(site: "account.mirakl.net"))
    }

    func testPasswordFieldAfterAPasswordStaysALogin() {
        let fill = LoginFill { _ in }
        fill.shedFocusChanged(focus(.password))
        fill.shedFilled(password: true)
        fill.shedFocusChanged(focus(.password))
        XCTAssertEqual(fill.offer, .pickLogin(site: "account.mirakl.net", field: .password))
    }

    func testAnotherSiteDropsTheCode() {
        let fill = LoginFill { _ in }
        fill.shedFocusChanged(focus(.text))
        fill.shedFilled(password: true)
        fill.shedFocusChanged(focus(.text, "example.com"))
        XCTAssertEqual(fill.offer, .pickLogin(site: "example.com", field: .text))
        fill.shedFocusChanged(focus(.text))
        XCTAssertEqual(fill.offer, .pickLogin(site: "account.mirakl.net", field: .text))
    }

    func testFocusGoneWhileThePageLoadsKeepsTheCode() {
        let fill = LoginFill { _ in }
        fill.shedFocusChanged(focus(.password))
        fill.shedFilled(password: true)
        fill.shedFocusChanged(focus(nil, nil))
        fill.shedFocusChanged(focus(.text))
        XCTAssertEqual(fill.offer, .enterCode(site: "account.mirakl.net"))
    }

    func testResetDropsTheCode() {
        let fill = LoginFill { _ in }
        fill.shedFocusChanged(focus(.text))
        fill.shedFilled(password: true)
        fill.reset()
        fill.shedFocusChanged(focus(.text))
        XCTAssertEqual(fill.offer, .pickLogin(site: "account.mirakl.net", field: .text))
    }
}
