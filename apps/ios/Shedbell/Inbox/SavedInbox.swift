import Foundation

/// What was waiting when the app last heard from each shed, so the inbox isn't empty until they
/// answer again. Holds only what a card shows, encrypted while the phone is locked, never backed
/// up, and for a day at most: anything older is ignored and deleted.
@MainActor
final class SavedInbox {
    static let maxAge: TimeInterval = 24 * 60 * 60
    /// An unchanged list is written again only when the saved time is this old.
    private static let renewAfter: TimeInterval = 60 * 60
    private static let format = 1

    private struct File: Codable {
        let format: Int
        let sheds: [String: Entry]
    }

    private struct Entry: Codable {
        /// When the shed last said so.
        let asOf: Date
        let cards: [Card]
    }

    /// Not the question an agent asks, only that there is one; never a note or an answer.
    private struct Card: Codable, Equatable {
        let id: String
        let reason: String
        let app: String?
        let title: String?
        let agent: String?
        let createdAt: Date?
        let wantsAnswer: Bool

        init(_ request: HelpRequest) {
            id = request.id
            reason = request.reason
            app = request.app
            title = request.title
            agent = request.agent
            createdAt = request.createdAt
            wantsAnswer = request.ask != nil
        }

        var request: HelpRequest {
            HelpRequest(
                id: id, status: .pending, reason: reason, app: app, title: title, agent: agent,
                createdAt: createdAt, ask: wantsAnswer ? "" : nil)
        }
    }

    /// How the file is read and written; tests lock the phone here.
    struct Disk {
        var read: (URL) throws -> Data = { try Data(contentsOf: $0) }
        var write: (Data, URL) throws -> Void = { try $0.write(to: $1, options: [.atomic, .completeFileProtection]) }
    }

    private let url: URL
    private let disk: Disk
    private let now: () -> Date
    /// What the file says, by `ShedService.id`.
    private var entries: [String: Entry] = [:]
    /// There is a file, but it can't be read now: iOS may start the app while the phone is locked.
    private var isLocked = false
    /// The last write failed: the file is older than `entries`.
    private var isBehind = false

    init(url: URL = .cachesDirectory.appending(path: "inbox.json"), disk: Disk = Disk(), now: @escaping () -> Date = { .now }) {
        self.url = url
        self.disk = disk
        self.now = now
        load()
    }

    func isCurrent(_ asOf: Date) -> Bool {
        (0...Self.maxAge).contains(now().timeIntervalSince(asOf))
    }

    func requests(on shedID: String) -> (asOf: Date, requests: [HelpRequest])? {
        if isLocked { load() }
        return entries[shedID].map { ($0.asOf, $0.cards.map(\.request)) }
    }

    /// A shed's answer at `asOf`. Sessions the human started themselves are no use later, and neither are
    /// approvals (1Password, sudo): the shed forgets those when it restarts.
    func save(_ requests: [HelpRequest], on shedID: String, asOf: Date) {
        if isLocked { load() }
        let cards = requests.filter {
            $0.status == .pending && !$0.isRemote && !ApprovalView.shows($0.id) && !SudoView.shows($0.id)
        }.map(Card.init)
        let old = entries[shedID]
        let isFresh = old.map { asOf.timeIntervalSince($0.asOf) < Self.renewAfter } ?? true
        if cards == old?.cards ?? [], isFresh, !isBehind { return }
        entries[shedID] = cards.isEmpty ? nil : Entry(asOf: asOf, cards: cards)
        write(without: Set(old?.cards.map(\.id) ?? []).subtracting(cards.map(\.id)))
    }

    /// Forgets every shed but these.
    func keep(only shedIDs: [String]) {
        if isLocked { load() }
        let gone = entries.filter { !shedIDs.contains($0.key) }
        if gone.isEmpty, !isLocked { return }
        entries = entries.filter { shedIDs.contains($0.key) }
        write(without: Set(gone.values.flatMap(\.cards).map(\.id)))
    }

    /// These requests were closed, on whichever shed.
    func remove(_ ids: Set<String>) {
        if isLocked { load() }
        if isLocked { return note(ids) }
        guard entries.values.contains(where: { $0.cards.contains { ids.contains($0.id) } }) else { return }
        drop(ids)
        write(without: ids)
    }

    private func drop(_ ids: Set<String>) {
        entries = entries.compactMapValues { entry in
            let cards = entry.cards.filter { !ids.contains($0.id) }
            return cards.isEmpty ? nil : Entry(asOf: entry.asOf, cards: cards)
        }
    }

    // MARK: - File

    private func load() {
        isLocked = false
        let data: Data
        do {
            data = try disk.read(url)
        } catch CocoaError.fileReadNoSuchFile {
            return
        } catch {
            isLocked = true
            return
        }
        isBehind = false
        let file = try? JSONDecoder().decode(File.self, from: data)
        if let file, file.format == Self.format { entries = file.sheds.filter { isCurrent($0.value.asOf) } }
        let noted = noted
        drop(noted)
        // Too old, closed, damaged or from another version: gone for good.
        if entries.isEmpty || entries.count != file?.sheds.count || !noted.isEmpty { write(without: []) }
    }

    /// `ids` were in the file and must not come back, even if it can't be changed now.
    private func write(without ids: Set<String>) {
        do {
            if entries.isEmpty {
                try? FileManager.default.removeItem(at: url)
            } else {
                try disk.write(JSONEncoder().encode(File(format: Self.format, sheds: entries)), url)
                var values = URLResourceValues()
                values.isExcludedFromBackup = true
                var url = url
                try url.setResourceValues(values)
            }
            isLocked = false
            isBehind = false
            try? FileManager.default.removeItem(at: notes)
        } catch {
            isBehind = true
            note(ids)
        }
    }

    /// Requests closed while the phone was locked, by id: next to the file, readable while locked.
    private var notes: URL { url.appendingPathExtension("closed") }

    private var noted: Set<String> {
        (try? JSONDecoder().decode(Set<String>.self, from: Data(contentsOf: notes))) ?? []
    }

    private func note(_ ids: Set<String>) {
        if ids.isEmpty { return }
        do {
            try JSONEncoder().encode(noted.union(ids)).write(to: notes, options: .completeFileProtectionUntilFirstUserAuthentication)
        } catch {
            try? FileManager.default.removeItem(at: url)
        }
    }
}
