import UIKit
import UserNotifications

/// Receives the APNs token and notification taps (cold start included) and forwards them to `AppModel`.
@MainActor
final class AppDelegate: NSObject, UIApplicationDelegate {
    let model = AppModel()

    func application(
        _ application: UIApplication,
        didFinishLaunchingWithOptions launchOptions: [UIApplication.LaunchOptionsKey: Any]? = nil
    ) -> Bool {
        // Set before launch finishes so a tap that launched the app is delivered to us.
        UNUserNotificationCenter.current().delegate = self
        // Benchmarks: `-openRequest <id>` opens that request's session directly.
        if let requestID = UserDefaults.standard.string(forKey: "openRequest"), !requestID.isEmpty {
            model.openSession(requestID: requestID)
        }
        return true
    }

    func application(_ application: UIApplication, didRegisterForRemoteNotificationsWithDeviceToken deviceToken: Data) {
        model.push.didRegister(deviceToken: deviceToken)
    }

    func application(_ application: UIApplication, didFailToRegisterForRemoteNotificationsWithError error: Error) {
        model.push.didFailToRegister(error)
    }

    /// A silent push: these requests were closed, on another device or by the agent.
    func application(
        _ application: UIApplication, didReceiveRemoteNotification userInfo: [AnyHashable: Any]
    ) async -> UIBackgroundFetchResult {
        guard let closed = userInfo["closed_request_ids"] as? [String] else { return .noData }
        model.inbox.takeBack(Set(closed))
        return await AppModel.clearNotifications(ofRequests: Set(closed)) ? .newData : .noData
    }
}

extension AppDelegate: UNUserNotificationCenterDelegate {
    nonisolated func userNotificationCenter(
        _ center: UNUserNotificationCenter,
        willPresent notification: UNNotification,
        withCompletionHandler completionHandler: @escaping (UNNotificationPresentationOptions) -> Void
    ) {
        Task { @MainActor in self.model.notificationArrived() }
        completionHandler([.banner, .list, .sound])
    }

    nonisolated func userNotificationCenter(
        _ center: UNUserNotificationCenter,
        didReceive response: UNNotificationResponse,
        withCompletionHandler completionHandler: @escaping () -> Void
    ) {
        let requestID = response.notification.request.content.userInfo["request_id"] as? String
        let opened = response.actionIdentifier == UNNotificationDefaultActionIdentifier
        Task { @MainActor in
            if opened, let requestID, !requestID.isEmpty {
                self.model.openSession(requestID: requestID)
            }
        }
        completionHandler()
    }
}
