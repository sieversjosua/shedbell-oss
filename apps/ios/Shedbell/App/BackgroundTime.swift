import UIKit

/// Keeps iOS from suspending the app until `end`, or until iOS wants the time back (about 30 s).
@MainActor
final class BackgroundTime {
    /// UIKit's background tasks (recorded in tests).
    struct System {
        var begin: @MainActor (_ expired: @escaping @MainActor @Sendable () -> Void) -> UIBackgroundTaskIdentifier
        var end: @MainActor (UIBackgroundTaskIdentifier) -> Void

        static let app = System(
            begin: { UIApplication.shared.beginBackgroundTask(expirationHandler: $0) },
            end: { UIApplication.shared.endBackgroundTask($0) })
    }

    private let system: System
    private var id = UIBackgroundTaskIdentifier.invalid

    init(_ system: System) {
        self.system = system
        id = system.begin { [weak self] in self?.end() }
    }

    /// Only the first call counts: iOS kills an app that keeps a task, and each may end only once.
    func end() {
        guard id != .invalid else { return }
        system.end(id)
        id = .invalid
    }
}
