import Foundation
import UserNotifications

/// Tells the human on this Mac when their iPhone can't reach it, so an outage can't go unnoticed
/// for hours: the menu-bar icon only dims, and pushes still ring, so the phone looks broken
/// instead. Rings once per outage and withdraws the notification when Tailscale is back.
@MainActor
final class ReachabilityAlert {
    /// Short Tailscale hiccups (a restart, a network switch) shouldn't ring.
    static let grace: TimeInterval = 60
    static let identifier = "shedbell.unreachable"

    private var since: Date?
    private var shown = false
    private let post: (_ title: String, _ body: String) -> Void
    private let withdraw: () -> Void

    init(
        post: @escaping (_ title: String, _ body: String) -> Void = ReachabilityAlert.postNotification,
        withdraw: @escaping () -> Void = ReachabilityAlert.withdrawNotification
    ) {
        self.post = post
        self.withdraw = withdraw
    }

    /// Called on every poll. `paired`: a phone is registered, so someone expects this Mac to answer.
    /// Before that, the setup window explains what's missing.
    func update(tailscale: TailscaleState, paired: Bool, now: Date = Date()) {
        guard paired, !tailscale.isReady else {
            if shown { withdraw() }
            since = nil
            shown = false
            return
        }
        let start = since ?? now
        since = start
        guard !shown, now.timeIntervalSince(start) >= Self.grace else { return }
        shown = true
        post("Your iPhone can't reach this Mac", Self.explain(tailscale))
    }

    static func explain(_ state: TailscaleState) -> String {
        switch state {
        case .notInstalled: "Tailscale isn't installed. Requests still ring, but won't open on the phone."
        case .notRunning: "Tailscale isn't running. Open it, or requests ring but won't open on the phone."
        case .needsLogin: "Tailscale is logged out. Log in again, or requests ring but won't open on the phone."
        case .connecting(let detail): "Shedbell can't get this Mac's Tailscale address (\(detail)). Requests ring but won't open on the phone."
        case .ready: ""
        }
    }

    nonisolated static func postNotification(title: String, body: String) {
        let center = UNUserNotificationCenter.current()
        Task {
            // Asked only now, when there's something worth saying; a denial just leaves the dimmed icon.
            guard (try? await center.requestAuthorization(options: [.alert, .sound])) == true else { return }
            let content = UNMutableNotificationContent()
            content.title = title
            content.body = body
            content.sound = .default
            try? await center.add(UNNotificationRequest(identifier: identifier, content: content, trigger: nil))
        }
    }

    nonisolated static func withdrawNotification() {
        UNUserNotificationCenter.current().removeDeliveredNotifications(withIdentifiers: [identifier])
    }
}
