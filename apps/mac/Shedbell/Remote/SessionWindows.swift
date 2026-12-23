import AppKit
import SwiftUI

/// One resizable window per request on another machine. While any is open, Shedbell shows in the
/// Dock and the app switcher like any app; afterwards it goes back to the menu bar only.
@MainActor
final class SessionWindows: NSObject, NSWindowDelegate {
    static let shared = SessionWindows()

    private var open: [RequestKey: (window: NSWindow, session: MacSession)] = [:]
    /// Per window: a resize outside a drag (zoom, full screen, tiling) waiting to settle.
    private var settling: [ObjectIdentifier: Task<Void, Never>] = [:]

    func open(shed: ShedClient, request: HelpRequest) {
        let key = RequestKey(shed: shed.id, request: request.id)
        NSApp.setActivationPolicy(.regular)
        NSApp.activate(ignoringOtherApps: true)
        if let existing = open[key] {
            existing.window.makeKeyAndOrderFront(nil)
            return
        }
        let session = MacSession(shed: shed, request: request)
        let window = NSWindow(
            contentRect: Self.initialFrame(),
            styleMask: [.titled, .closable, .miniaturizable, .resizable, .fullSizeContentView],
            backing: .buffered, defer: false)
        window.title = shed.displayName
        window.subtitle = request.isRemote ? "Remote control" : request.reason
        window.titlebarAppearsTransparent = false
        window.toolbarStyle = .unifiedCompact
        window.isReleasedWhenClosed = false
        window.minSize = NSSize(width: 640, height: 420)
        window.collectionBehavior.insert(.fullScreenPrimary)
        window.contentViewController = NSHostingController(rootView: MacSessionView(session: session))
        window.setFrame(Self.initialFrame(), display: false)
        window.center()
        window.setFrameAutosaveName("Session")
        window.delegate = self
        session.onFinished = { [weak window] in window?.close() }
        session.viewport = Self.videoArea(of: window)
        session.density = window.backingScaleFactor
        open[key] = (window, session)
        window.makeKeyAndOrderFront(nil)
        session.start()
    }

    func windowWillClose(_ notification: Notification) {
        guard let window = notification.object as? NSWindow,
              let entry = open.first(where: { $0.value.window === window })
        else { return }
        entry.value.session.windowClosed()
        open[entry.key] = nil
        settling.removeValue(forKey: ObjectIdentifier(window))?.cancel()
        if open.isEmpty {
            NSApp.setActivationPolicy(.accessory)
        }
    }

    /// A drag reports its size once it ends.
    func windowDidEndLiveResize(_ notification: Notification) {
        guard let window = notification.object as? NSWindow else { return }
        settled(window)
    }

    /// Zoom, full screen and tiling animate through many sizes; the last one counts.
    func windowDidResize(_ notification: Notification) {
        guard let window = notification.object as? NSWindow, !window.inLiveResize else { return }
        let id = ObjectIdentifier(window)
        settling[id]?.cancel()
        settling[id] = Task { [weak self, weak window] in
            try? await Task.sleep(for: .milliseconds(300))
            guard !Task.isCancelled, let self, let window else { return }
            self.settled(window)
        }
    }

    private func settled(_ window: NSWindow) {
        settling.removeValue(forKey: ObjectIdentifier(window))?.cancel()
        guard let session = open.values.first(where: { $0.window === window })?.session,
              let area = Self.videoArea(of: window)
        else { return }
        session.resize(to: area)
    }

    /// The window's content minus the bottom bar, in points.
    private static func videoArea(of window: NSWindow) -> CGSize? {
        let content = window.contentLayoutRect.size
        let area = CGSize(width: content.width.rounded(), height: (content.height - bottomBarHeight).rounded())
        return area.width > 0 && area.height > 0 ? area : nil
    }

    /// Height of `MacSessionView`'s bar under the video.
    private static let bottomBarHeight: CGFloat = 58

    /// Most of the screen: the other machine's screen should be readable.
    private static func initialFrame() -> NSRect {
        let visible = NSScreen.main?.visibleFrame ?? NSRect(x: 0, y: 0, width: 1440, height: 900)
        let width = (visible.width * 0.85).rounded()
        let height = (visible.height * 0.88).rounded()
        return NSRect(x: visible.midX - width / 2, y: visible.midY - height / 2, width: width, height: height)
    }
}

struct MacSessionView: View {
    @ObservedObject var session: MacSession
    @State private var answer = ""
    @State private var showWindows = false

    var body: some View {
        VStack(spacing: 0) {
            ZStack {
                Color.black
                MacVideo(session: session, playout: session.playout)
                overlay
            }
            bar
        }
        .alert(
            "Shedbell",
            isPresented: Binding(get: { session.actionError != nil }, set: { if !$0 { session.actionError = nil } })
        ) {
            Button("OK", role: .cancel) {}
        } message: {
            Text(session.actionError ?? "")
        }
    }

    // MARK: - State over the video

    @ViewBuilder private var overlay: some View {
        switch session.phase {
        case .connecting where session.hasVideo:
            reconnecting
        case .live where session.hasVideo && session.isQuiet:
            reconnecting
        case .connecting:
            status {
                ProgressView().controlSize(.small)
                Text("Connecting to \(session.shed.displayName)…")
            }
        case .live, .closed:
            if let notice = session.copiedNotice {
                VStack {
                    Spacer()
                    Label(notice, systemImage: "doc.on.clipboard")
                        .padding(.horizontal, 12).padding(.vertical, 6)
                        .background(.regularMaterial, in: Capsule())
                        .padding(.bottom, 16)
                }
                .transition(.opacity)
                .allowsHitTesting(false)
            }
        case .disconnected(let message):
            status {
                Image(systemName: "wifi.exclamationmark").font(.title2)
                Text(message)
                Button("Reconnect") { session.connect() }
                    .keyboardShortcut(.defaultAction)
            }
        case .needsAttention(let message):
            status {
                Image(systemName: "exclamationmark.triangle").font(.title2)
                Text(message).multilineTextAlignment(.center)
                Button("Try Again") { session.connect() }
                    .keyboardShortcut(.defaultAction)
            }
        case .ended(let message):
            status {
                Image(systemName: "checkmark.circle").font(.title2)
                Text(message)
                Button("Close Window") { session.onFinished() }
                    .keyboardShortcut(.defaultAction)
            }
        }
    }

    /// Coming back after a drop: the last frame stays, with a quiet note on top.
    private var reconnecting: some View {
        VStack {
            HStack(spacing: 8) {
                ProgressView().controlSize(.small)
                Text("Reconnecting…")
            }
            .padding(.horizontal, 12).padding(.vertical, 6)
            .background(.regularMaterial, in: Capsule())
            .padding(.top, 12)
            Spacer()
        }
        .allowsHitTesting(false)
    }

    private func status<Content: View>(@ViewBuilder _ content: () -> Content) -> some View {
        VStack(spacing: 10, content: content)
            .padding(20)
            .frame(maxWidth: 420)
            .background(.regularMaterial, in: RoundedRectangle(cornerRadius: 12))
    }

    // MARK: - Bottom bar

    private var bar: some View {
        HStack(spacing: 12) {
            VStack(alignment: .leading, spacing: 2) {
                Text(session.isRemote ? "Remote control of \(session.shed.displayName)" : session.request.reason)
                    .font(.headline)
                    .lineLimit(1)
                if let context = session.request.context, !session.isRemote {
                    Text(context)
                        .font(.caption)
                        .foregroundStyle(.secondary)
                        .lineLimit(1)
                }
            }
            .layoutPriority(1)
            Spacer(minLength: 8)
            Button {
                showWindows = true
            } label: {
                Label("Window", systemImage: "macwindow.on.rectangle")
            }
            .help("Show another window, or the whole screen")
            .popover(isPresented: $showWindows, arrowEdge: .top) {
                WindowList(session: session) { showWindows = false }
            }
            if session.isRemote {
                Button("Disconnect") { session.resolve() }
                    .disabled(session.isFinishing)
            } else {
                if let ask = session.request.ask {
                    TextField(ask, text: $answer)
                        .textFieldStyle(.roundedBorder)
                        .frame(minWidth: 160, idealWidth: 260, maxWidth: 320)
                        .onSubmit { session.resolve(answer: answer) }
                }
                Button("Can't Fix") { session.decline() }
                    .disabled(session.isFinishing)
                Button("Done") { session.resolve(answer: answer) }
                    .buttonStyle(.borderedProminent)
                    .disabled(session.isFinishing)
            }
        }
        .controlSize(.large)
        .padding(.horizontal, 14)
        .padding(.vertical, 10)
        .background(.bar)
    }
}

/// The other machine's windows, to show one instead of the whole screen.
private struct WindowList: View {
    let session: MacSession
    let dismiss: () -> Void
    @State private var windows: [ShedWindow]?

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            row("Whole Screen", systemImage: "display") { session.show(windowID: nil) }
            Divider().padding(.vertical, 4)
            if let windows {
                if windows.isEmpty {
                    Text("No windows").foregroundStyle(.secondary).padding(8)
                }
                ScrollView {
                    VStack(alignment: .leading, spacing: 0) {
                        ForEach(windows) { window in
                            row(window.title.isEmpty ? window.app : "\(window.app) – \(window.title)",
                                systemImage: "macwindow") { session.show(windowID: window.id) }
                        }
                    }
                }
                .frame(maxHeight: 360)
            } else {
                ProgressView().controlSize(.small).padding(8)
            }
        }
        .padding(6)
        .frame(width: 340)
        .task { windows = await session.windows() }
    }

    private func row(_ title: String, systemImage: String, action: @escaping () -> Void) -> some View {
        Button {
            action()
            dismiss()
        } label: {
            Label(title, systemImage: systemImage)
                .lineLimit(1)
                .frame(maxWidth: .infinity, alignment: .leading)
                .padding(.horizontal, 8)
                .padding(.vertical, 5)
                .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
    }
}
