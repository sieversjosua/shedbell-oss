import UserNotifications
import XCTest
@testable import Shedbell

/// The shed's silent push after a request closed on another device. Needs notification permission,
/// which only a tap can give: skipped on a fresh simulator, and left out of the checks on GitHub.
@MainActor
final class TakeBackTests: XCTestCase {
    private let center = UNUserNotificationCenter.current()

    func testClosedRequestsLoseTheirNotifications() async throws {
        let status = await center.notificationSettings().authorizationStatus
        try XCTSkipUnless(status == .authorized, "notifications aren't allowed on this simulator")
        center.removeAllDeliveredNotifications()
        for id in ["r_done", "r_waiting"] {
            let content = UNMutableNotificationContent()
            content.title = "Shedbell"
            content.body = "An agent needs you"
            content.userInfo = ["request_id": id]
            try await center.add(UNNotificationRequest(identifier: "push-\(id)", content: content, trigger: nil))
        }
        try await waitForDelivered(["r_done", "r_waiting"])

        // What UIKit calls for a push with `content-available`.
        let handler = #selector(UIApplicationDelegate.application(_:didReceiveRemoteNotification:fetchCompletionHandler:))
        XCTAssertTrue(AppDelegate.instancesRespond(to: handler))
        let delegate = AppDelegate()
        let result = await delegate.application(.shared, didReceiveRemoteNotification: [
            "aps": ["content-available": 1], "closed_request_ids": ["r_done", "r_older"],
        ])
        XCTAssertEqual(result, .newData)
        // Gone by the time the handler returns: iOS may suspend the app right after.
        let left = await delivered()
        XCTAssertEqual(left, ["r_waiting"])

        let nothing = await delegate.application(.shared, didReceiveRemoteNotification: ["closed_request_ids": ["r_done"]])
        XCTAssertEqual(nothing, .noData)
        center.removeAllDeliveredNotifications()
    }

    private func delivered() async -> Set<String> {
        Set(await center.deliveredNotifications().compactMap { $0.request.content.userInfo["request_id"] as? String })
    }

    private func waitForDelivered(_ ids: Set<String>) async throws {
        for _ in 0..<60 {
            if await delivered() == ids { return }
            try await Task.sleep(for: .milliseconds(50))
        }
        let now = await delivered()
        XCTFail("delivered: \(now)")
    }
}
