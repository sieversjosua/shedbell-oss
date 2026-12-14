import AppKit
import ApplicationServices
import CoreGraphics

/// macOS privacy grants for Shedbell.app. The daemon runs as our child, so what macOS grants
/// this process it grants the daemon too (TCC attributes children to the responsible app).
enum Permissions {
    static var screenRecording: Bool { CGPreflightScreenCaptureAccess() }
    static var accessibility: Bool { AXIsProcessTrusted() }

    /// Shows the system prompt once; afterwards the user must flip the switch in System Settings.
    static func requestScreenRecording() {
        if !CGRequestScreenCaptureAccess() { openSettings(.screenRecording) }
    }

    static func requestAccessibility() {
        let options = ["AXTrustedCheckOptionPrompt": true] as CFDictionary
        if !AXIsProcessTrustedWithOptions(options) { openSettings(.accessibility) }
    }

    enum Pane: String {
        case screenRecording = "Privacy_ScreenCapture"
        case accessibility = "Privacy_Accessibility"
        case loginItems = "com.apple.LoginItems-Settings.extension"
    }

    static func openSettings(_ pane: Pane) {
        let url: URL? = switch pane {
        case .loginItems: URL(string: "x-apple.systempreferences:\(pane.rawValue)")
        default: URL(string: "x-apple.systempreferences:com.apple.preference.security?\(pane.rawValue)")
        }
        if let url { NSWorkspace.shared.open(url) }
    }
}
