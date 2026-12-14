import XCTest

final class SpikeUITests: XCTestCase {
    let app = XCUIApplication()

    private func shot(_ name: String) {
        let attachment = XCTAttachment(screenshot: XCUIScreen.main.screenshot())
        attachment.name = name
        attachment.lifetime = .keepAlways
        add(attachment)
    }

    private func dumpTree(_ name: String) {
        let attachment = XCTAttachment(string: app.debugDescription)
        attachment.name = name
        attachment.lifetime = .keepAlways
        add(attachment)
        print("TREE \(name):\n\(app.debugDescription)")
    }

    func testEnableProvider() {
        app.launch()
        app.buttons["Enable provider"].tap()
        sleep(2)
        shot("enable-prompt")
        print("SPRINGBOARD:\n\(XCUIApplication(bundleIdentifier: "com.apple.springboard").debugDescription)")
        print("APP:\n\(app.debugDescription)")
        for name in ["Allow", "Turn On", "Enable", "Use", "Erlauben"] {
            let button = app.alerts.buttons[name]
            if button.exists { button.tap(); break }
            let spring = XCUIApplication(bundleIdentifier: "com.apple.springboard").buttons[name]
            if spring.exists { spring.tap(); break }
        }
        sleep(2)
        shot("after-enable")
    }

    func testWebSheet() {
        app.launch()
        app.buttons["Open web sheet"].tap()
        let user = app.webViews.textFields.firstMatch
        XCTAssertTrue(user.waitForExistence(timeout: 10))
        user.tap()
        sleep(3)
        shot("web-focused")
        dumpTree("web-focused")
    }

    func testNativeField() {
        app.launch()
        app.textFields["nativeUser"].tap()
        sleep(3)
        shot("native-focused")
        dumpTree("native-focused")
    }

    func testEnableInSettings() {
        let settings = XCUIApplication(bundleIdentifier: "com.apple.Preferences")
        settings.terminate()
        settings.launch()
        let general = settings.buttons["com.apple.settings.general"]
        XCTAssertTrue(general.waitForExistence(timeout: 8), "no General row")
        general.tap()
        sleep(1)
        print("SETTINGS-GENERAL:\n\(settings.debugDescription)")
        let autofill = settings.buttons.matching(NSPredicate(format: "label CONTAINS 'Passw'")).firstMatch
        XCTAssertTrue(autofill.waitForExistence(timeout: 5), "no AutoFill row")
        autofill.tap()
        sleep(2)
        shot("autofill-settings")
        print("SETTINGS-AUTOFILL:\n\(settings.debugDescription)")
        let row = settings.switches.matching(NSPredicate(format: "label CONTAINS 'Spike'")).firstMatch
        XCTAssertTrue(row.waitForExistence(timeout: 5), "no Spike switch")
        row.tap()
        sleep(2)
        shot("autofill-settings-on")
        print("SETTINGS-AFTER:\n\(settings.debugDescription)")
    }
}
