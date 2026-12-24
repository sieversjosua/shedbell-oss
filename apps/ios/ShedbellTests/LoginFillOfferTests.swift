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
        fill.shedFocusChanged(ShedFocus())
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

    /// The shed can fail to read a page for a moment; choosing a login takes longer than that.
    func testAChoiceSurvivesAMomentWithoutAField() throws {
        var sent = [InputEvent]()
        let fill = LoginFill { sent.append($0) }
        let target = AutofillTarget(site: "login.example.com", window: 42)
        let field = ShedFocus(field: .text, site: target.site, loginTarget: target)
        fill.shedFocusChanged(field)
        fill.start()
        let choice = try XCTUnwrap(fill.picker)
        fill.shedFocusChanged(ShedFocus())
        XCTAssertEqual(fill.picker?.id, choice.id)
        fill.picked(choice, username: "alex", password: "example")
        XCTAssertTrue(sent.isEmpty, "typed without a field")
        fill.shedFocusChanged(field)
        guard sent.count == 1, case .login("alex", "example", target)? = sent.first else { return XCTFail("\(sent.count) sent") }
        fill.shedFocusChanged(field)
        XCTAssertEqual(sent.count, 1)
    }

    func testALoginWaitingForItsFieldNeverGoesIntoAnother() throws {
        let target = AutofillTarget(site: "login.example.com", window: 42)
        for other in [
            ShedFocus(field: .password, site: target.site, loginTarget: target),
            ShedFocus(field: .text, site: "evil.example", loginTarget: nil),
            ShedFocus(field: .text, site: target.site, loginTarget: AutofillTarget(site: target.site, window: 22)),
            ShedFocus(field: nil, site: "evil.example"),
        ] {
            let fill = LoginFill { _ in XCTFail("Sent to another field") }
            let field = ShedFocus(field: .text, site: target.site, loginTarget: target)
            fill.shedFocusChanged(field)
            fill.start()
            let choice = try XCTUnwrap(fill.picker)
            fill.shedFocusChanged(ShedFocus())
            fill.picked(choice, username: "alex", password: "example")
            fill.shedFocusChanged(other)
            fill.shedFocusChanged(field)
        }
    }

    /// Away in another app while choosing: the connection ends and comes back.
    func testAChoiceSurvivesAReconnectButOnlyForItsField() throws {
        let target = AutofillTarget(site: "login.example.com", window: 42)
        let original = ShedFocus(field: .password, site: target.site, loginTarget: target)
        for (now, fills) in [
            (original, true),
            (ShedFocus(field: .text, site: target.site, loginTarget: target), false),
            (ShedFocus(field: .password, site: target.site, loginTarget: AutofillTarget(site: target.site, window: 22)), false),
            (ShedFocus(field: .password, site: "other.example.com"), false),
        ] {
            for choosesFirst in [true, false] {
                var sent = [InputEvent]()
                let fill = LoginFill { sent.append($0) }
                fill.shedFocusChanged(original)
                fill.start()
                let choice = try XCTUnwrap(fill.picker)
                fill.leave()
                fill.reset(keepingPicker: true)
                XCTAssertEqual(fill.picker?.id, choice.id)
                if choosesFirst { fill.picked(choice, username: "alex", password: "example") }
                XCTAssertTrue(sent.isEmpty)
                fill.shedFocusChanged(ShedFocus())
                fill.shedFocusChanged(now)
                if !choosesFirst { fill.picked(choice, username: "alex", password: "example") }
                XCTAssertEqual(sent.count, fills ? 1 : 0)
                XCTAssertNil(fill.picker)
            }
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

    func testTwoStepLoginSurvivesNavigationOnlyForTheSameSite() {
        var passwords = [String]()
        let fill = LoginFill { event in
            if case .fill(let value, .password) = event { passwords.append(value) }
        }
        let site = "accounts.google.com"
        fill.shedFocusChanged(focus(.text, site))
        fill.fill(username: "alex", password: "example", into: .text, site: site)
        fill.shedFilled(password: false)
        fill.shedFocusChanged(focus(nil, nil))
        XCTAssertNil(fill.offer)
        fill.shedFocusChanged(focus(.password, site))
        guard fill.offer == .typePassword(site: site) else { return XCTFail("asked for a second login") }
        fill.start()
        XCTAssertEqual(passwords, ["example"])
        XCTAssertEqual(fill.offer, .pickLogin(site: site, field: .password))
    }

    func testTwoStepLoginCannotMoveToAnotherWindowOnTheSameSite() {
        let fill = LoginFill { _ in }
        let target = AutofillTarget(site: "login.example.com", window: 42)
        fill.shedFocusChanged(ShedFocus(field: .text, site: target.site, loginTarget: target))
        fill.fill(username: "alex", password: "example", into: .text, site: target.site)
        fill.shedFilled(password: false)
        fill.shedFocusChanged(ShedFocus())
        let other = AutofillTarget(site: target.site, window: 43)
        fill.shedFocusChanged(ShedFocus(field: .password, site: target.site, loginTarget: other))
        XCTAssertEqual(fill.offer, .pickLogin(site: target.site, field: .password))
    }

    func testChangingSiteDropsTheSavedPassword() {
        for site in [nil, "example.com"] {
            let fill = LoginFill { _ in }
            fill.shedFocusChanged(focus(.text))
            fill.fill(username: "alex", password: "example", into: .text, site: "account.mirakl.net")
            fill.shedFilled(password: false)
            fill.shedFocusChanged(focus(.password, site))
            XCTAssertEqual(fill.offer, .pickLogin(site: site, field: .password))
            fill.shedFocusChanged(focus(.password))
            XCTAssertEqual(fill.offer, .pickLogin(site: "account.mirakl.net", field: .password))
        }
    }

    func testPickerResultIsDiscardedIfTheSiteChangedWhileOpen() {
        let fill = LoginFill { _ in XCTFail("sent a login to a different site") }
        fill.shedFocusChanged(focus(.password))
        fill.shedFocusChanged(focus(.password, "example.com"))
        fill.fill(username: "", password: "example", into: .password, site: "account.mirakl.net")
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

    private func codeField(_ site: String? = "github.com") -> ShedFocus {
        var focus = ShedFocus(field: .text, site: site)
        focus.code = true
        return focus
    }

    func testACodeFieldAsksForItsCodeRightAway() throws {
        var sent = [InputEvent]()
        let fill = LoginFill { sent.append($0) }
        fill.shedFocusChanged(codeField())
        XCTAssertEqual(fill.offer, .enterCode(site: "github.com"))
        fill.start()
        let choice = try XCTUnwrap(fill.picker)
        XCTAssertTrue(choice.code)
        XCTAssertEqual(choice.address.host, "github.com")
        // Split fields and redraws move the focus around; the code still goes in, once.
        fill.shedFocusChanged(focus(nil, nil))
        fill.shedFocusChanged(codeField())
        fill.picked(choice, code: "123456")
        fill.picked(choice, code: "123456")
        XCTAssertNil(fill.picker)
        XCTAssertEqual(sent.count, 2)
        guard case .key(.selectAll)? = sent.first else { return XCTFail("the old code stays") }
        guard case .paste("123456")? = sent.last else { return XCTFail("not pasted") }
    }

    func testACodeNeverGoesToAnotherSite() throws {
        let fill = LoginFill { _ in XCTFail("Sent a code to another site") }
        for next in [codeField("example.com"), focus(.password, "github.com")] {
            fill.shedFocusChanged(codeField())
            fill.start()
            let choice = try XCTUnwrap(fill.picker)
            fill.shedFocusChanged(next)
            XCTAssertNil(fill.picker)
            fill.picked(choice, code: "123456")
        }
    }

    func testComingBackWithACodeOpensItsFieldOnce() {
        let fill = LoginFill { _ in }
        fill.shedFocusChanged(codeField())
        fill.leave()
        fill.reset()
        fill.shedFocusChanged(codeField())
        XCTAssertEqual(fill.picker?.code, true)
        fill.dismissPicker()
        fill.reset()
        fill.shedFocusChanged(codeField())
        XCTAssertNil(fill.picker)

        fill.shedFocusChanged(focus(.text))
        fill.leave()
        fill.reset()
        fill.shedFocusChanged(codeField())
        XCTAssertNil(fill.picker, "a login field was left, not a code's")
    }
}
