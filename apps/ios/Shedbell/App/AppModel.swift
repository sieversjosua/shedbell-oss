import Combine
import Foundation
import UIKit
import UserNotifications

/// Which request's session is on screen, and on which shed. Changing it swaps the session cover;
/// finding the shed (after a push tap) updates it in place.
struct SessionRoute: Identifiable, Equatable {
    enum Target {
        /// Asking the sheds which one has the request.
        case locating
        case shed(any ShedService)
        /// No shed has it, or none of those that might have it answered.
        case missing(title: String, message: String, canRetry: Bool)
    }

    /// The request id.
    let id: String
    var target: Target
    var request: HelpRequest?

    var shed: (any ShedService)? {
        if case .shed(let shed) = target { return shed }
        return nil
    }

    init(id: String, shed: any ShedService, request: HelpRequest? = nil) {
        self.id = id
        target = .shed(shed)
        self.request = request
    }

    init(id: String, target: Target) {
        self.id = id
        self.target = target
    }

    static func == (a: SessionRoute, b: SessionRoute) -> Bool {
        guard a.id == b.id, a.request == b.request else { return false }
        switch (a.target, b.target) {
        case (.locating, .locating): return true
        case (.shed(let x), .shed(let y)): return x.id == y.id
        case let (.missing(t1, m1, r1), .missing(t2, m2, r2)): return t1 == t2 && m1 == m2 && r1 == r2
        default: return false
        }
    }
}

/// Done / Can't fix, held back for a few seconds so a mis-tap can be undone. Once the shed hears
/// about it the agent continues, which cannot be taken back.
struct PendingFinish: Equatable {
    enum Outcome: Equatable {
        case resolve(note: String?, answer: String? = nil)
        case decline(note: String?)
    }

    /// The shed the request is on; the outcome goes there.
    let shed: any ShedService
    let requestID: String
    let reason: String
    let outcome: Outcome
    /// The request as the session last saw it: who asked, for the Done screen.
    var request: HelpRequest? = nil

    var key: RequestKey { RequestKey(shed: shed.id, request: requestID) }

    var isResolve: Bool {
        if case .resolve = outcome { return true }
        return false
    }

    func send() async throws {
        switch outcome {
        case .resolve(let note, let answer): try await shed.resolve(requestID: requestID, note: note, answer: answer)
        case .decline(let note): try await shed.decline(requestID: requestID, note: note)
        }
    }

    static func == (a: PendingFinish, b: PendingFinish) -> Bool {
        a.key == b.key && a.reason == b.reason && a.outcome == b.outcome
    }
}

/// A `shedbell://pair` link the system opened us with (e.g. scanned with the Camera app).
enum IncomingPairing: Identifiable, Equatable {
    case link(PairingLink)
    case invalid(PairingLink.ParseError)

    var id: String {
        switch self {
        case .link(let link): "link:\(link.candidates.joined(separator: ","))"
        case .invalid(let error): "invalid:\(error)"
        }
    }
}

/// App-wide state: the paired sheds, the open session, push registration, the inbox, and demo mode.
@MainActor
final class AppModel: ObservableObject {
    @Published var activeSession: SessionRoute? {
        didSet { if let opening, activeSession?.id != opening.requestID { dropOpening() } }
    }
    /// The human tapped a notification, not something in the inbox: the session is just there,
    /// without sliding in over a list they didn't ask for.
    private(set) var opensDirectly = false
    /// Already connecting while its screen is still on the way; `SessionView` takes it over.
    private var opening: SessionController?
    /// Set while the demo runs; it then replaces the paired sheds everywhere.
    @Published private(set) var demo: DemoShed?
    @Published var incomingPairing: IncomingPairing?
    @Published private(set) var pendingFinish: PendingFinish?
    @Published var finishError: String?
    /// The shed a remote session is being started on.
    @Published private(set) var connecting: String?
    @Published var connectError: String?

    static let undoWindow: Duration = .seconds(5)
    private var finishTask: Task<Void, Never>?
    /// Before a Done / Can't fix that didn't reach the shed is sent once more. Tests shorten it.
    private let finishRetryAfter: Duration
    private let background: BackgroundTime.System

    let push = PushRegistrar()
    let inbox = InboxModel()
    let store: ShedStore
    /// The client for a paired shed (a fake one in tests and screenshots).
    private let client: (PairedShed) -> any ShedService
    private var locating: Task<Void, Never>?
    private var closedRequests: AnyCancellable?

    static let demoKey = "demoMode"
    private static let demoNotificationID = "demo-arrival"
    /// Removing a notification waits for the system's answer, which can take minutes on a simulator that
    /// just started, so never on the main thread. In order, so leaving can't remove the next demo's notification.
    private static let demoNotifications = DispatchQueue(label: "demo-notifications")
    private var demoArrival: Task<Void, Never>?

    init(
        store: ShedStore? = nil, client: ((PairedShed) -> any ShedService)? = nil,
        finishRetryAfter: Duration = .seconds(1), background: BackgroundTime.System = .app
    ) {
        self.finishRetryAfter = finishRetryAfter
        self.background = background
        var store = store
        var client = client
        #if DEBUG
        if MockSheds.enabled {
            store = ShedStore(inMemory: MockSheds.paired)
            client = MockSheds.service
        }
        #endif
        self.store = store ?? ShedStore()
        self.client = client ?? { ShedClient($0) }
        closedRequests = inbox.$history.sink { Self.clearNotifications(of: $0) }
        // The demo survives a relaunch (reviewers may switch apps), starting over fresh.
        if UserDefaults.standard.bool(forKey: Self.demoKey) { demo = DemoShed() }
        #if DEBUG
        if DemoCapture.enabled, demo != nil {
            // Captures ring the phone with `simctl push`, which needs permission; the demo itself never asks.
            Task { _ = try? await UNUserNotificationCenter.current().requestAuthorization(options: [.alert, .sound]) }
        }
        #endif
    }

    /// The sheds the app talks to: the demo while it runs, else the paired ones.
    var sheds: [any ShedService] {
        if let demo { return [demo] }
        return store.sheds.map(client)
    }

    /// Adds a shed (QR code, `shedbell://pair` link, typed address) or updates the one it matches.
    /// Pairing a real shed ends the demo.
    func pair(host: String, link: PairingLink?) {
        store.pair(host: host, link: link)
        push.shedPaired(host)
        leaveDemo()
        refreshInbox()
    }

    func unpair(host: String) {
        store.remove(host: host)
        if activeSession?.shed?.id == host { activeSession = nil }
        refreshInbox()
    }

    // MARK: - Demo

    /// Starts (or restarts) the demo. A second request rings in after a few seconds, with a local
    /// notification if notifications are already allowed; the demo never asks for permission.
    func enterDemo() {
        commitFinish()
        activeSession = nil
        let shed = DemoShed()
        demo = shed
        UserDefaults.standard.set(true, forKey: Self.demoKey)
        demoArrival?.cancel()
        demoArrival = Task { [weak self] in
            try? await Task.sleep(for: .seconds(DemoShed.arrivalDelay))
            guard !Task.isCancelled else { return }
            self?.refreshInbox()
        }
        Task { await Self.scheduleDemoNotification() }
    }

    func leaveDemo() {
        guard demo != nil else { return }
        commitFinish()
        activeSession = nil
        demo = nil
        UserDefaults.standard.set(false, forKey: Self.demoKey)
        demoArrival?.cancel()
        demoArrival = nil
        let id = Self.demoNotificationID
        Self.demoNotifications.async {
            let center = UNUserNotificationCenter.current()
            center.removePendingNotificationRequests(withIdentifiers: [id])
            center.removeDeliveredNotifications(withIdentifiers: [id])
        }
        refreshInbox()
    }

    private static func scheduleDemoNotification() async {
        let center = UNUserNotificationCenter.current()
        switch await center.notificationSettings().authorizationStatus {
        case .authorized, .provisional, .ephemeral: break
        default: return
        }
        let (id, requestID, delay) = (demoNotificationID, DemoShed.codeID, DemoShed.arrivalDelay)
        demoNotifications.async {
            let content = UNMutableNotificationContent()
            content.title = "Shedbell Demo"
            content.body = "An agent needs you"
            content.sound = .default
            content.threadIdentifier = "shedbell"
            content.userInfo = ["request_id": requestID]
            let trigger = UNTimeIntervalNotificationTrigger(timeInterval: delay, repeats: false)
            // Replaces a pending one.
            UNUserNotificationCenter.current().add(UNNotificationRequest(identifier: id, content: content, trigger: trigger))
        }
    }

    // MARK: - Sessions

    /// A request from the inbox: its shed is known.
    func openSession(_ item: ShedRequest) {
        guard let shed = sheds.first(where: { $0.id == item.shedID }) else { return }
        open(SessionRoute(id: item.request.id, shed: shed, request: item.request))
    }

    /// A request from a push (or `-openRequest`): the shed the inbox saw it on, the only shed, or
    /// whichever shed answers for it.
    func openSession(requestID: String) {
        guard activeSession?.id != requestID else { return }
        let sheds = self.sheds
        opensDirectly = true
        if let shedID = inbox.shedID(for: requestID), let shed = sheds.first(where: { $0.id == shedID }) {
            open(SessionRoute(id: requestID, shed: shed))
        } else if sheds.count == 1, let shed = sheds.first {
            // As before multi-shed: no extra round trip; the session says if the request is gone.
            open(SessionRoute(id: requestID, shed: shed))
        } else if !sheds.isEmpty {
            locate(requestID, on: sheds)
        }
        // Long enough for the app to come up from a cold start.
        Task {
            try? await Task.sleep(for: .seconds(1))
            opensDirectly = false
        }
    }

    /// Connects to a shed's screen without an agent asking (`POST /v1/remote`).
    func connect(to shed: any ShedService) {
        guard connecting == nil, activeSession == nil else { return }
        connecting = shed.id
        let device = UIDevice.current.name
        Task { [weak self] in
            do {
                let request = try await shed.startRemote(device: device)
                guard let self, self.connecting == shed.id else { return }
                self.connecting = nil
                self.open(SessionRoute(id: request.id, shed: shed, request: request))
            } catch {
                guard let self, self.connecting == shed.id else { return }
                self.connecting = nil
                if error is CancellationError { return }
                self.connectError = error.localizedDescription
            }
        }
    }

    /// Leaves a remote session and tells the shed right away: no agent is waiting, so there is
    /// nothing to undo. If the shed doesn't hear it, it ends the session itself after 2 minutes.
    func endRemote(on shed: any ShedService, requestID: String) {
        closeSession()
        Task { try? await shed.resolve(requestID: requestID, note: nil, answer: nil) }
    }

    /// Asks the sheds that didn't answer again (or all of them).
    func retryLocating() {
        guard let route = activeSession, route.shed == nil else { return }
        locate(route.id, on: sheds)
    }

    private func open(_ route: SessionRoute) {
        locating?.cancel()
        locating = nil
        // Not over another session: the shed would end that one while it is still on screen.
        if activeSession == nil { connectEarly(route) }
        activeSession = route
    }

    private func connectEarly(_ route: SessionRoute) {
        guard let shed = route.shed, !ApprovalView.shows(route.id), !SudoView.shows(route.id) else { return }
        dropOpening()
        let session = SessionController(route: route, shed: shed)
        session.startEarly()
        opening = session
    }

    private func dropOpening() {
        opening?.stop()
        opening = nil
    }

    /// The session for a screen that appears: the one already connecting, or a new one.
    func session(for route: SessionRoute, shed: any ShedService) -> SessionController {
        guard let opening, opening.key == RequestKey(shed: shed.id, request: route.id) else {
            return SessionController(route: route, shed: shed)
        }
        self.opening = nil
        return opening
    }

    private func locate(_ requestID: String, on sheds: [any ShedService]) {
        locating?.cancel()
        activeSession = SessionRoute(id: requestID, target: .locating)
        locating = Task { [weak self] in
            let outcome = await RequestLocator.locate(requestID, on: sheds)
            guard !Task.isCancelled, let self, self.activeSession?.id == requestID else { return }
            self.locating = nil
            switch outcome {
            case .found(let shed, let request):
                let route = SessionRoute(id: requestID, shed: shed, request: request)
                self.connectEarly(route)
                self.activeSession = route
            case .missing(let unanswered, let errors):
                let (title, message) = await Self.describeMissing(asked: sheds, unanswered: unanswered, errors: errors)
                guard !Task.isCancelled, self.activeSession?.id == requestID else { return }
                self.activeSession = SessionRoute(
                    id: requestID, target: .missing(title: title, message: message, canRetry: !unanswered.isEmpty))
            }
        }
    }

    /// Why the request couldn't be opened: no shed knows it, or the ones that might didn't answer.
    private static func describeMissing(
        asked: [any ShedService], unanswered: [any ShedService], errors: [ShedError]
    ) async -> (String, String) {
        if unanswered.isEmpty {
            return ("Request not found", "None of your sheds knows this request. The agent may have withdrawn it, or it came from a shed that isn't paired with this iPhone.")
        }
        if unanswered.count == asked.count {
            // Nobody answered: most likely this iPhone's Tailscale, so say that if it is.
            let first = unanswered[0]
            let reason = await ShedReachability.explain(errors.first ?? .unreachable, shedName: first.displayName)
            let title = asked.count == 1 ? "Can't reach \(first.displayName)" : "Can't reach your sheds"
            if reason.hasPrefix("Tailscale") || asked.count == 1 { return (title, reason) }
            return (title, "None of your sheds answered. Check that your sheds are awake and Shedbell is running.")
        }
        let names = ListFormatter.localizedString(byJoining: unanswered.map(\.displayName))
        return ("Request not found", "The sheds that answered don't know this request. \(names) didn't answer, so it may be there: check that it's awake, then try again.")
    }

    /// `handled`: the request was resolved or declined, so drop it from the list right away.
    func closeSession(handled key: RequestKey? = nil) {
        locating?.cancel()
        locating = nil
        activeSession = nil
        if let key { inbox.remove(key) }
        refreshInbox()
    }

    /// Closes the session now and tells the shed after the undo window.
    func finishLater(_ finish: PendingFinish) {
        commitFinish()
        pendingFinish = finish
        inbox.hidden.insert(finish.key)
        activeSession = nil
        finishTask = Task { [weak self] in
            try? await Task.sleep(for: Self.undoWindow)
            guard !Task.isCancelled else { return }
            self?.commitFinish()
        }
    }

    /// Takes a held-back Done / Can't fix back and reopens its window: a mis-tap usually means
    /// the work isn't finished.
    func undoFinish() {
        finishTask?.cancel()
        finishTask = nil
        guard let finish = pendingFinish else { return }
        inbox.hidden.remove(finish.key)
        pendingFinish = nil
        open(SessionRoute(id: finish.requestID, shed: finish.shed, request: finish.request))
    }

    /// From the Done screen: send the held-back outcome now and go straight to the next request.
    func openNext(_ item: ShedRequest) {
        commitFinish()
        openSession(item)
    }

    /// Sends a held-back Done / Can't fix right away (undo window over, or the app is leaving).
    func commitFinish() {
        finishTask?.cancel()
        finishTask = nil
        guard let finish = pendingFinish else { return }
        pendingFinish = nil
        // Not inside the task: the app may be suspended before that starts.
        let background = BackgroundTime(background)
        Task { [weak self, finishRetryAfter] in
            do {
                do {
                    try await finish.send()
                } catch ShedError.unreachable, ShedError.hostNotFound {
                    // Safe even if only the shed's answer got lost: closing a closed request changes nothing.
                    try? await Task.sleep(for: finishRetryAfter)
                    try await finish.send()
                }
            } catch {
                self?.finishError = "Couldn't tell \(finish.shed.displayName) about \"\(finish.reason)\": \(error.localizedDescription)"
            }
            background.end()
            self?.inbox.hidden.remove(finish.key)
            self?.refreshInbox()
        }
    }

    /// Handles `shedbell://` links. Pairing replaces whatever is on screen, including a session.
    func open(url: URL) {
        guard url.scheme?.lowercased() == PairingLink.scheme else { return }
        let incoming: IncomingPairing
        do {
            incoming = .link(try PairingLink(url: url))
        } catch let error as PairingLink.ParseError {
            incoming = .invalid(error)
        } catch {
            return
        }
        guard activeSession != nil else {
            incomingPairing = incoming
            return
        }
        closeSession()
        // Let the session cover finish dismissing before presenting the sheet.
        Task { [weak self] in
            try? await Task.sleep(for: .milliseconds(600))
            self?.incomingPairing = incoming
        }
    }

    func notificationArrived() {
        refreshInbox()
    }

    /// A closed request's notification would still call the human from the lock screen.
    private static func clearNotifications(of closed: [ShedRequest]) {
        let ids = Set(closed.map(\.request.id))
        guard !ids.isEmpty else { return }
        Task { await clearNotifications(ofRequests: ids) }
    }

    /// Returns once they are gone: a silent push wakes the app only until its handler is done.
    @discardableResult
    static func clearNotifications(ofRequests ids: Set<String>) async -> Bool {
        let center = UNUserNotificationCenter.current()
        func stale() async -> [String] {
            await center.deliveredNotifications().filter { notification in
                (notification.request.content.userInfo["request_id"] as? String).map(ids.contains) ?? false
            }.map(\.request.identifier)
        }
        let identifiers = await stale()
        guard !identifiers.isEmpty else { return false }
        center.removeDeliveredNotifications(withIdentifiers: identifiers)
        for _ in 0..<20 {
            if await stale().isEmpty { break }
            try? await Task.sleep(for: .milliseconds(50))
        }
        return true
    }

    private func refreshInbox() {
        let sheds = self.sheds
        guard !sheds.isEmpty else { return }
        Task { await inbox.refresh(sheds: sheds) }
    }
}
