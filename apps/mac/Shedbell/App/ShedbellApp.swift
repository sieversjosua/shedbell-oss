import AppKit
import SwiftUI

/// Menu-bar app around the Rust core (docs/protocol.md). Bundle id com.shedbell.mac is the
/// identity macOS ties Screen Recording and Accessibility to; the daemon runs as our child.
@main
struct ShedbellApp: App {
    @NSApplicationDelegateAdaptor(AppDelegate.self) private var delegate
    @ObservedObject private var model = AppDelegate.model
    @ObservedObject private var machines = AppDelegate.machines

    var body: some Scene {
        MenuBarExtra {
            MenuContent().environmentObject(model).environmentObject(machines)
        } label: {
            Image(nsImage: model.isReady || !model.daemonReachable ? MenuBarIcon.regular : MenuBarIcon.dimmed)
            let waiting = model.pending.count + machines.waiting.count
            if waiting > 0 {
                Text(String(waiting))
            }
        }
        .menuBarExtraStyle(.menu)
    }
}

@MainActor
final class AppDelegate: NSObject, NSApplicationDelegate {
    static let model = AppModel()
    /// The other Shedbell machines on the tailnet and their requests.
    static let machines = Machines()

    func applicationDidFinishLaunching(_ notification: Notification) {
        // Under XCTest the app is only a host: no daemon, no windows, no single-instance exit.
        if ProcessInfo.processInfo.environment["XCTestConfigurationFilePath"] != nil { return }
        quitIfAlreadyRunning()
        Self.model.start()
        Self.machines.start()
        let firstRun = !UserDefaults.standard.bool(forKey: "setupShown")
        UserDefaults.standard.set(true, forKey: "setupShown")
        openSetupSoon(always: firstRun)
    }

    func applicationWillTerminate(_ notification: Notification) {
        Self.machines.stop()
        Self.model.stop()
    }

    func applicationShouldHandleReopen(_ sender: NSApplication, hasVisibleWindows flag: Bool) -> Bool {
        if !flag { Windows.shared.show(.setup) }
        return false
    }

    /// Two copies (say, one from Downloads, one from Applications) would fight over the daemon port.
    private func quitIfAlreadyRunning() {
        let me = ProcessInfo.processInfo.processIdentifier
        let others = NSRunningApplication.runningApplications(withBundleIdentifier: "com.shedbell.mac")
            .filter { $0.processIdentifier != me }
        guard !others.isEmpty else { return }
        others.first?.activate()
        NSApplication.shared.terminate(nil)
    }

    /// Gives the daemon a moment to answer, so the window opens with real status instead of
    /// placeholders, and stays closed on a later launch (at login, say) if nothing needs doing.
    private func openSetupSoon(always: Bool) {
        Task { @MainActor in
            try? await Task.sleep(for: .milliseconds(400))
            await Self.model.poll()
            if always || Self.model.needsSetup { Windows.shared.show(.setup) }
        }
    }
}

/// The app's two windows, created once and reused (an LSUIElement app has no window menu).
@MainActor
final class Windows {
    enum Kind { case setup, pairing }

    static let shared = Windows()
    private var windows: [Kind: NSWindow] = [:]

    /// Asks the windows themselves: SwiftUI never calls `onDisappear` for a closed window that is
    /// kept for reuse. A minimised one counts as open, so it is up to date when it comes back.
    var isAnyOpen: Bool { windows.values.contains { $0.isVisible || $0.isMiniaturized } }

    func show(_ kind: Kind) {
        let window = self.window(kind)
        AppDelegate.model.windowWillOpen()
        if !window.isVisible { window.center() }
        window.makeKeyAndOrderFront(nil)
        NSApplication.shared.activate(ignoringOtherApps: true)
    }

    /// The window of this kind, created on first use.
    func window(_ kind: Kind) -> NSWindow {
        if let window = windows[kind] { return window }
        let window = make(kind)
        windows[kind] = window
        return window
    }

    private func make(_ kind: Kind) -> NSWindow {
        let model = AppDelegate.model
        let window: NSWindow
        switch kind {
        case .setup:
            window = NSWindow(contentViewController: NSHostingController(rootView: SetupView().environmentObject(model)))
            window.title = "Shedbell Setup"
            window.styleMask = [.titled, .closable, .miniaturizable, .fullSizeContentView]
            window.titlebarAppearsTransparent = true
            window.titleVisibility = .hidden
        case .pairing:
            window = NSWindow(contentViewController: NSHostingController(rootView: PairingView().environmentObject(model)))
            window.title = "Pair your iPhone"
            window.styleMask = [.titled, .closable]
        }
        window.isReleasedWhenClosed = false
        window.isMovableByWindowBackground = true
        window.setContentSize(window.contentViewController?.view.fittingSize ?? window.frame.size)
        return window
    }
}
