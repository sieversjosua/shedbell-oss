import Foundation

/// Help requests across the paired sheds: pending ones and a short history, merged newest first.
/// Each shed is refreshed on its own, so a slow or unreachable one never holds up or hides the
/// others; overlapping refreshes of one shed share one request.
@MainActor
final class InboxModel: ObservableObject {
    /// A shed whose last refresh failed, for a quiet line in the inbox.
    struct Problem: Identifiable, Equatable {
        let shedID: String
        let shedName: String
        let error: ShedError
        /// The error in words, Tailscale on this iPhone included.
        let message: String

        var id: String { shedID }
    }

    /// What the inbox last heard from a shed.
    enum Reachability: Equatable {
        case checking, reachable, unreachable(String)
    }

    @Published private(set) var requests: [ShedRequest] = []
    /// Closed requests, most recently closed first.
    @Published private(set) var history: [ShedRequest] = []
    /// Requests closed locally whose Done / Can't fix is still in its undo window.
    @Published var hidden: Set<RequestKey> = [] {
        didSet { publish() }
    }
    /// Some shed answered, or all of them have reported.
    @Published private(set) var hasLoaded = false
    /// Failing sheds, in pairing order.
    @Published private(set) var problems: [Problem] = []
    @Published private(set) var reachability: [String: Reachability] = [:]
    /// More than one shed: rows say which one a request is on.
    @Published private(set) var showsShedNames = false

    private let historyLimit = 20
    private let saved: SavedInbox?

    /// Without `saved`, nothing is kept for the next start.
    init(saved: SavedInbox? = nil) {
        self.saved = saved
    }

    /// One shed's part of the inbox.
    private final class Source {
        var shed: any ShedService
        var requests: [HelpRequest] = []
        /// When the shed sent `requests`; `confirmed` once that was in this run, not read from disk.
        var asOf: Date?
        var confirmed = false
        var loaded = false
        /// The last refresh failed: why, and how this iPhone's Tailscale looked then.
        var failure: (error: ShedError, tunnel: ShedReachability.Tunnel)?
        var inFlight: Task<Void, Never>?
        var waiting = false
        var revision: UInt64?

        init(shed: any ShedService) {
            self.shed = shed
        }
    }

    /// In the order of the sheds given.
    private var sources: [Source] = []

    /// Points the inbox at these sheds, keeping what it knows about the ones it already shows.
    func use(_ sheds: [any ShedService]) {
        let ids = sheds.map(\.id)
        if ids == sources.map(\.shed.id) {
            let renamed = zip(sheds, sources).contains { $0.displayName != $1.shed.displayName }
            for (shed, source) in zip(sheds, sources) { source.shed = shed }
            if fillIn() || renamed { publish() }
            return
        }
        var kept: [String: Source] = [:]
        for source in sources {
            if ids.contains(source.shed.id) {
                kept[source.shed.id] = source
            } else {
                source.inFlight?.cancel()
            }
        }
        sources = sheds.map { shed in
            let source = kept[shed.id] ?? Source(shed: shed)
            source.shed = shed
            return source
        }
        fillIn()
        publish()
    }

    /// Saved requests for the sheds that haven't answered. Tried again whenever the inbox opens:
    /// iOS may have started the app while the phone was locked.
    @discardableResult
    private func fillIn() -> Bool {
        var filled = false
        for source in sources where source.asOf == nil {
            guard let saved = saved?.requests(on: source.shed.id) else { continue }
            source.asOf = saved.asOf
            source.requests = saved.requests
            filled = true
        }
        return filled
    }

    /// Refreshes every shed in parallel.
    func refresh(sheds: [any ShedService]) async {
        use(sheds)
        await withTaskGroup(of: Void.self) { group in
            for source in sources {
                group.addTask { @MainActor [weak self] in await self?.refresh(source) }
            }
        }
    }

    /// Start with a snapshot, then wait for changes. Older hosts and errors use timed polling.
    func poll(sheds: [any ShedService], every interval: Duration = .seconds(3)) async {
        use(sheds)
        await withTaskGroup(of: Void.self) { group in
            for source in sources {
                group.addTask { @MainActor [weak self] in
                    var since: UInt64?
                    while !Task.isCancelled {
                        guard let self else { return }
                        await self.refresh(source, after: since)
                        since = source.revision
                        if since == nil { try? await Task.sleep(for: interval) }
                    }
                }
            }
        }
    }

    /// The request was closed from this phone.
    func remove(_ key: RequestKey) {
        remove([key.request], from: sources.filter { $0.shed.id == key.shed })
    }

    /// A push says these were closed; it doesn't say on which shed.
    func takeBack(_ ids: Set<String>) {
        remove(ids, from: sources)
    }

    private func remove(_ ids: Set<String>, from sources: [Source]) {
        saved?.remove(ids) // also for a shed that hasn't answered, or isn't shown during the demo
        for source in sources {
            source.requests.removeAll { ids.contains($0.id) && $0.status == .pending }
        }
        publish()
    }

    /// The shed that has `requestID`, if the inbox has seen it there.
    func shedID(for requestID: String) -> String? {
        sources.first { $0.confirmed && $0.requests.contains { $0.id == requestID } }?.shed.id
    }

    /// Whether the shed presses any key. Shedbell for Mac 0.2.0 only knows a few (no ⌘R, no ⌘Space)
    /// and drops the rest silently; it also answers the inbox without a revision.
    func takesAnyKey(shedID: String) -> Bool {
        guard let source = sources.first(where: { $0.shed.id == shedID }), source.loaded, source.failure == nil else {
            return true
        }
        return source.revision != nil
    }

    // MARK: - Refreshing

    private func refresh(_ source: Source, after revision: UInt64? = nil) async {
        if let inFlight = source.inFlight {
            if source.waiting && revision == nil {
                // Pull-to-refresh, push and foreground activation must never queue behind a wait.
                inFlight.cancel()
            } else {
                await inFlight.value
                if source.inFlight == inFlight { source.inFlight = nil }
                return
            }
        }
        let shed = source.shed
        let task = Task { [weak self] in
            let result: Result<[HelpRequest], ShedError>
            do {
                let snapshot = try await shed.inbox(after: revision)
                guard !Task.isCancelled else { return }
                source.revision = snapshot.revision
                result = .success(snapshot.requests)
            } catch is CancellationError {
                return
            } catch {
                guard !Task.isCancelled else { return }
                source.revision = nil
                result = .failure(error as? ShedError ?? .unreachable)
            }
            await self?.apply(result, to: source)
        }
        source.waiting = revision != nil
        source.inFlight = task
        if revision != nil {
            await withTaskCancellationHandler { await task.value } onCancel: { task.cancel() }
        } else {
            await task.value
        }
        if source.inFlight == task { source.inFlight = nil }
    }

    private func apply(_ result: Result<[HelpRequest], ShedError>, to source: Source) async {
        switch result {
        case .success(let requests):
            source.requests = requests
            source.asOf = .now
            source.confirmed = true
            source.failure = nil
        case .failure(let error):
            // Another shed answering already proves the tunnel works; no need to probe.
            let tunnel: ShedReachability.Tunnel
            if anyReachable { tunnel = .working } else { tunnel = await ShedReachability.tunnel(for: error) }
            guard !Task.isCancelled else { return }
            source.failure = (error, tunnel)
        }
        source.loaded = true
        // A shed removed meanwhile is simply no longer listed.
        if sources.contains(where: { $0 === source }) { publish() }
    }

    // MARK: - Merging

    private func publish() {
        save()
        let all = sources.flatMap { source in
            source.requests.map {
                ShedRequest(
                    shedID: source.shed.id, shedName: source.shed.displayName, request: $0,
                    isConfirmed: source.confirmed)
            }
        }
        let pending = Self.newestFirst(all.filter { $0.request.status == .pending && !hidden.contains($0.id) }) {
            $0.createdAt
        }
        let closed = Array(Self.newestFirst(all.filter { $0.request.status != .pending }) {
            $0.updatedAt ?? $0.createdAt
        }.prefix(historyLimit))
        if pending != requests { requests = pending }
        if closed != history { history = closed }

        // A Tailscale problem seen earlier is moot once any shed answers.
        let tunnelWorks = anyReachable
        let problems = sources.compactMap { source -> Problem? in
            guard let failure = source.failure else { return nil }
            let name = source.shed.displayName
            let message = ShedReachability.message(
                for: failure.error, shedName: name, tunnel: tunnelWorks ? .working : failure.tunnel)
            return Problem(shedID: source.shed.id, shedName: name, error: failure.error, message: message)
        }
        if problems != self.problems { self.problems = problems }
        var reachability: [String: Reachability] = [:]
        for source in sources {
            reachability[source.shed.id] = if let problem = problems.first(where: { $0.shedID == source.shed.id }) {
                .unreachable(problem.message)
            } else {
                source.loaded ? .reachable : .checking
            }
        }
        if reachability != self.reachability { self.reachability = reachability }
        let loaded = tunnelWorks || sources.allSatisfy(\.loaded)
        if loaded != hasLoaded { hasLoaded = loaded }
        let names = sources.count > 1
        if names != showsShedNames { showsShedNames = names }
    }

    /// Keeps what the sheds said for the next start, and drops what has been waiting too long for them.
    private func save() {
        guard let saved else { return }
        for source in sources {
            guard let asOf = source.asOf, !(source.shed is DemoShed) else { continue }
            if !saved.isCurrent(asOf) {
                saved.save([], on: source.shed.id, asOf: asOf)
                if !source.confirmed { source.requests = [] }
            } else if source.confirmed {
                let shown = source.requests.filter { !hidden.contains(RequestKey(shed: source.shed.id, request: $0.id)) }
                saved.save(shown, on: source.shed.id, asOf: asOf)
            }
        }
    }

    private var anyReachable: Bool {
        sources.contains { $0.loaded && $0.failure == nil }
    }

    /// Newest first; ties keep the sheds' own order (each shed lists newest first).
    private static func newestFirst(_ items: [ShedRequest], date: (HelpRequest) -> Date?) -> [ShedRequest] {
        items.enumerated()
            .sorted { a, b in
                let da = date(a.element.request) ?? .distantPast
                let db = date(b.element.request) ?? .distantPast
                return da != db ? da > db : a.offset < b.offset
            }
            .map(\.element)
    }
}
