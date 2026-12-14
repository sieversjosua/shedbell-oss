import AppKit

/// Where Tailscale stands on this Mac, combining what the daemon reports with what we can see
/// locally (installed? running?), so the fix-it step is specific.
enum TailscaleState: Equatable {
    case notInstalled
    case notRunning
    case needsLogin
    case connecting(String)
    case ready(host: String, owner: String)

    static let bundleIdentifiers = ["io.tailscale.ipn.macsys", "io.tailscale.ipn.macos"]
    static let downloadURL = URL(string: "https://tailscale.com/download/mac")!

    static var installedApp: URL? {
        bundleIdentifiers.lazy.compactMap { NSWorkspace.shared.urlForApplication(withBundleIdentifier: $0) }.first
            ?? (FileManager.default.fileExists(atPath: "/Applications/Tailscale.app") ? URL(fileURLWithPath: "/Applications/Tailscale.app") : nil)
    }

    static var isRunning: Bool {
        NSWorkspace.shared.runningApplications.contains { app in
            app.bundleIdentifier.map(bundleIdentifiers.contains) ?? false
        }
    }

    static func current(from status: ShedStatus.Tailscale?) -> TailscaleState {
        if let status, status.ok, let host = status.host, let owner = status.owner {
            return .ready(host: host, owner: owner)
        }
        guard installedApp != nil else { return .notInstalled }
        let error = status?.error ?? ""
        if error.contains("not logged in") { return .needsLogin }
        if !isRunning || error.contains("not connected") || error.contains("not installed") { return .notRunning }
        return .connecting(error.isEmpty ? "Waiting for Tailscale" : error)
    }

    var isReady: Bool {
        if case .ready = self { return true }
        return false
    }

    static func openApp() {
        if let app = installedApp {
            NSWorkspace.shared.openApplication(at: app, configuration: NSWorkspace.OpenConfiguration())
        } else {
            NSWorkspace.shared.open(downloadURL)
        }
    }
}
