import XCTest
@testable import Shedbell

/// The paired-shed list: migration from the single shed of earlier versions, and the pairing rule.
@MainActor
final class ShedStoreTests: XCTestCase {
    private var defaults: UserDefaults!
    private let suite = "ShedStoreTests"
    private let date = Date(timeIntervalSince1970: 1_760_000_000)

    override func setUp() {
        UserDefaults().removePersistentDomain(forName: suite)
        defaults = UserDefaults(suiteName: suite)
    }

    override func tearDown() {
        UserDefaults().removePersistentDomain(forName: suite)
    }

    private func link(host: String? = nil, ip: String? = nil, name: String, owner: String? = "alex@example.com") -> PairingLink {
        PairingLink(host: host, ip: ip, name: name, owner: owner)
    }

    // MARK: - Migration

    func testMigratesTheSingleShed() {
        defaults.set("Mini.Tail1.ts.net", forKey: ShedAddress.storageKey)
        defaults.set("Mac mini", forKey: ShedAddress.nameKey)
        defaults.set("alex@example.com", forKey: ShedAddress.ownerKey)

        let store = ShedStore(defaults: defaults, now: date)
        XCTAssertEqual(store.sheds, [
            PairedShed(host: "mini.tail1.ts.net", name: "Mac mini", owner: "alex@example.com", pairedAt: date),
        ])
        XCTAssertNil(defaults.string(forKey: ShedAddress.storageKey), "the old keys are gone")

        // Saved: the next launch reads the list.
        let next = ShedStore(defaults: defaults, now: date.addingTimeInterval(60))
        XCTAssertEqual(next.sheds, store.sheds)
    }

    func testMigratesATypedAddressWithoutAName() {
        defaults.set("100.64.0.7", forKey: ShedAddress.storageKey)
        defaults.set("", forKey: ShedAddress.nameKey)
        let store = ShedStore(defaults: defaults, now: date)
        XCTAssertEqual(store.sheds.map(\.host), ["100.64.0.7"])
        XCTAssertNil(store.sheds.first?.name)
        XCTAssertEqual(store.sheds.first?.displayName, "100.64.0.7")
    }

    func testNothingToMigrate() {
        XCTAssertEqual(ShedStore(defaults: defaults).sheds, [])
    }

    func testRemovingTheLastShedDoesNotMigrateAgain() {
        defaults.set("mini.tail1.ts.net", forKey: ShedAddress.storageKey)
        let store = ShedStore(defaults: defaults)
        store.remove(host: "mini.tail1.ts.net")
        XCTAssertEqual(ShedStore(defaults: defaults).sheds, [])
    }

    // MARK: - Pairing

    func testPairingAnotherShedAddsIt() {
        let store = ShedStore(defaults: defaults)
        store.pair(host: "mini.tail1.ts.net", link: link(host: "mini.tail1.ts.net", name: "Mac mini"), at: date)
        store.pair(host: "macbook.tail1.ts.net", link: link(host: "macbook.tail1.ts.net", name: "MacBook Pro"), at: date)
        XCTAssertEqual(store.sheds.map(\.displayName), ["Mac mini", "MacBook Pro"], "never replaces the first")
        XCTAssertEqual(ShedStore(defaults: defaults).sheds, store.sheds, "persisted")
    }

    func testRepairingTheSameHostUpdatesIt() {
        let store = ShedStore(defaults: defaults)
        store.pair(host: "mini.tail1.ts.net", link: link(host: "mini.tail1.ts.net", name: "Mac mini"), at: date)
        store.pair(host: "macbook.tail1.ts.net", link: link(host: "macbook.tail1.ts.net", name: "MacBook Pro"), at: date)
        let later = date.addingTimeInterval(3600)
        store.pair(host: "mini.tail1.ts.net", link: link(host: "mini.tail1.ts.net", name: "Studio Mini"), at: later)
        XCTAssertEqual(store.sheds.map(\.displayName), ["Studio Mini", "MacBook Pro"], "renamed in place")
        XCTAssertEqual(store.sheds.first?.pairedAt, later)
    }

    func testSameNameWithANewAddressUpdatesIt() {
        let store = ShedStore(defaults: defaults)
        store.pair(host: "100.64.0.7", link: link(ip: "100.64.0.7", name: "Mac mini"), at: date)
        store.pair(host: "mini.tail1.ts.net", link: link(host: "mini.tail1.ts.net", ip: "100.64.0.9", name: "Mac mini"), at: date)
        XCTAssertEqual(store.sheds.map(\.host), ["mini.tail1.ts.net"])
    }

    func testTheCodesIPMatchesAShedPairedByIP() {
        let store = ShedStore(defaults: defaults)
        store.pair(host: "100.64.0.7", link: nil, at: date)
        // MagicDNS works now: the code's IP is the shed typed in earlier.
        store.pair(host: "mini.tail1.ts.net", link: link(host: "mini.tail1.ts.net", ip: "100.64.0.7", name: "Mac mini"), at: date)
        XCTAssertEqual(store.sheds, [
            PairedShed(host: "mini.tail1.ts.net", name: "Mac mini", owner: "alex@example.com", pairedAt: date),
        ])
    }

    func testTypingAPairedAddressKeepsItsName() {
        let store = ShedStore(defaults: defaults)
        store.pair(host: "mini.tail1.ts.net", link: link(host: "mini.tail1.ts.net", name: "Mac mini"), at: date)
        store.pair(host: "mini.tail1.ts.net", link: nil, at: date)
        XCTAssertEqual(store.sheds.map(\.displayName), ["Mac mini"])
        XCTAssertEqual(store.sheds.first?.owner, "alex@example.com")
    }

    func testSameNameOnAnotherAccountIsAnotherShed() {
        let store = ShedStore(defaults: defaults)
        store.pair(host: "mini.tail1.ts.net", link: link(host: "mini.tail1.ts.net", name: "Mac mini"), at: date)
        store.pair(
            host: "mini.tail9.ts.net",
            link: link(host: "mini.tail9.ts.net", name: "Mac mini", owner: "sam@example.com"), at: date)
        XCTAssertEqual(store.sheds.count, 2)
    }

    func testAPairingThatMatchesTwoShedsMergesThem() {
        let store = ShedStore(defaults: defaults)
        store.pair(host: "100.64.0.7", link: nil, at: date)
        store.pair(host: "old-name.tail1.ts.net", link: link(host: "old-name.tail1.ts.net", name: "Mac mini"), at: date)
        store.pair(host: "macbook.tail1.ts.net", link: link(host: "macbook.tail1.ts.net", name: "MacBook Pro"), at: date)
        // The IP matches the first, the name the second: both are this Mac.
        store.pair(host: "mini.tail1.ts.net", link: link(host: "mini.tail1.ts.net", ip: "100.64.0.7", name: "Mac mini"), at: date)
        XCTAssertEqual(store.sheds.map(\.host), ["mini.tail1.ts.net", "macbook.tail1.ts.net"])
    }

    func testRemove() {
        let store = ShedStore(defaults: defaults)
        store.pair(host: "a.ts.net", link: nil)
        store.pair(host: "b.ts.net", link: nil)
        store.remove(host: "a.ts.net")
        XCTAssertEqual(ShedStore(defaults: defaults).sheds.map(\.host), ["b.ts.net"])
        XCTAssertEqual(store.sheds.first?.displayName, "b", "the host's first label without a name")
    }

    func testUnreadableEntriesAreSkipped() throws {
        let json = #"[{"host":"mini.tail1.ts.net","name":"Mac mini"},{"host":"not a host!"},{"name":"no host"}]"#
        defaults.set(Data(json.utf8), forKey: ShedStore.storageKey)
        let store = ShedStore(defaults: defaults)
        XCTAssertEqual(store.sheds.map(\.host), ["mini.tail1.ts.net"])
    }
}
