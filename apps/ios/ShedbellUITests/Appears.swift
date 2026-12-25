import XCTest

extension XCUIElement {
    /// Like `waitForExistence(timeout:)`, which sleeps a full second before its first look even when the element is
    /// already there. This one looks at once. Only where a test reads a `frame` right after does that second help:
    /// the element may still be moving.
    func appears(within timeout: TimeInterval) -> Bool {
        let deadline = Date(timeIntervalSinceNow: timeout)
        while !exists {
            guard Date() < deadline else { return false }
            Thread.sleep(forTimeInterval: 0.1)
        }
        return true
    }
}
