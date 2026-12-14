import UIKit
import UserNotifications

/// Asks for notification permission, obtains the APNs token, trades it for a push handle at the
/// push relay, and registers both with every paired shed (docs/protocol.md, "Push relay").
@MainActor
final class PushRegistrar: ObservableObject {
    enum Registration: Equatable {
        case idle, registering, registered, failed(String)
    }

    /// Which APNs service issued our token. Development builds carry an embedded provisioning
    /// profile that says so; TestFlight and App Store builds have none and use production.
    static let apnsEnvironment: String = {
        guard let url = Bundle.main.url(forResource: "embedded", withExtension: "mobileprovision"),
              let data = try? Data(contentsOf: url)
        else { return "production" }
        // The profile is a CMS envelope around a plain-text plist; a byte search is enough here.
        let text = String(decoding: data, as: UTF8.self)
        guard let key = text.range(of: "<key>aps-environment</key>") else { return "production" }
        let rest = text[key.upperBound...].prefix(200)
        return rest.contains("<string>development</string>") ? "development" : "production"
    }()

    @Published private(set) var authorization: UNAuthorizationStatus = .notDetermined
    /// Per shed host.
    @Published private(set) var registrations: [String: Registration] = [:]

    private var token: String?
    private var hosts: [String] = []
    private var didRequestAuthorization = false
    private var uploads: [String: Task<Void, Never>] = [:]
    /// Keeps asking the relay for a handle after a shed was registered without one.
    private var relayRetry: Task<Void, Never>?

    /// All sheds together: failed if any failed, registering while any is, else registered.
    var registration: Registration {
        let states = hosts.compactMap { registrations[$0] }
        if let failure = states.first(where: { if case .failed = $0 { true } else { false } }) { return failure }
        if states.contains(.registering) { return .registering }
        if !states.isEmpty, states.allSatisfy({ $0 == .registered }) { return .registered }
        return .idle
    }

    /// Call once a shed is configured. Time-sensitive delivery comes from the entitlement;
    /// there is no separate authorization option for it.
    func start() async {
        if !didRequestAuthorization {
            didRequestAuthorization = true
            _ = try? await UNUserNotificationCenter.current().requestAuthorization(options: [.alert, .sound])
        }
        await refreshAuthorization()
        // Re-register on every launch: APNs tokens can change.
        UIApplication.shared.registerForRemoteNotifications()
    }

    func refreshAuthorization() async {
        authorization = await UNUserNotificationCenter.current().notificationSettings().authorizationStatus
    }

    /// Every launch (APNs tokens can change): registers with all sheds.
    func didRegister(deviceToken: Data) {
        token = deviceToken.map { String(format: "%02x", $0) }.joined()
        uploadToken(to: hosts)
    }

    func didFailToRegister(_ error: Error) {
        for host in hosts { registrations[host] = .failed(error.localizedDescription) }
    }

    /// The paired sheds changed: registers with the new ones (a shed that moved to another host
    /// counts as new) and forgets the removed ones.
    func shedsChanged(_ hosts: [String]) {
        let added = hosts.filter { !self.hosts.contains($0) }
        for host in self.hosts where !hosts.contains(host) {
            uploads.removeValue(forKey: host)?.cancel()
            registrations[host] = nil
        }
        self.hosts = hosts
        uploadToken(to: added)
    }

    /// Pairing (again) with a shed: registers with it even if it was paired before, since the
    /// Mac may have been reinstalled or reset since.
    func shedPaired(_ host: String) {
        if !hosts.contains(host) { hosts.append(host) }
        uploadToken(to: [host])
    }

    /// Gets a push handle (quickly, a few tries), then registers with each shed in parallel. An
    /// unreachable relay never blocks registration: the sheds still get the raw token (enough in
    /// direct mode), and the handle follows once the relay answers.
    private func uploadToken(to targets: [String]) {
        guard let token, !targets.isEmpty else { return }
        let name = UIDevice.current.name
        let environment = Self.apnsEnvironment
        let relay = PushRelay(url: PushRelay.configuredURL)
        // One relay call for all sheds.
        let handleTask = Task { await relay.handle(token: token, environment: environment, attempts: 3) }
        for host in targets {
            uploads[host]?.cancel()
            registrations[host] = .registering
            uploads[host] = Task { [weak self] in
                let handle = await handleTask.value
                if Task.isCancelled { return }
                let client = ShedClient(host: host)
                for attempt in 1...4 {
                    do {
                        try await client.registerDevice(
                            pushHandle: handle, apnsToken: token, environment: environment, name: name)
                        self?.registrations[host] = .registered
                        if handle == nil { self?.retryRelayLater() }
                        return
                    } catch is CancellationError {
                        return
                    } catch {
                        if attempt == 4 {
                            self?.registrations[host] = .failed(error.localizedDescription)
                            return
                        }
                        try? await Task.sleep(for: .seconds(1 << attempt))
                        if Task.isCancelled { return }
                    }
                }
            }
        }
    }

    /// Backs off from 30 s to 10 min; once the relay issues a handle, registers with all sheds
    /// again (the handle is cached by then, so that registration doesn't wait for the relay).
    private func retryRelayLater() {
        guard let token, relayRetry == nil else { return }
        let environment = Self.apnsEnvironment
        let relay = PushRelay(url: PushRelay.configuredURL)
        relayRetry?.cancel()
        relayRetry = Task { [weak self] in
            var delay: Duration = .seconds(30)
            while !Task.isCancelled {
                try? await Task.sleep(for: delay)
                if Task.isCancelled { return }
                if await relay.handle(token: token, environment: environment, attempts: 1) != nil {
                    self?.relayRetry = nil
                    self?.uploadToken(to: self?.hosts ?? [])
                    return
                }
                delay = min(delay * 2, .seconds(600))
            }
        }
    }
}

/// Client for the push relay (`POST /v1/handles`). A handle is an encrypted envelope around the
/// APNs token that only the relay can open; it's cached per token, environment and relay, since
/// the same inputs would only produce a differently encrypted equivalent. The cache expires after
/// a week, so a relay that rotated its key heals on its own.
struct PushRelay: Sendable {
    static let defaultURL = URL(string: "https://push.shedbell.com")!

    /// The default relay, or the `relayURL` user default (e.g. launch with
    /// `-relayURL http://my-mac.tailnet.ts.net:8787` to test a local `wrangler dev`).
    static var configuredURL: URL {
        if let text = UserDefaults.standard.string(forKey: "relayURL"),
           let url = URL(string: text.trimmingCharacters(in: .whitespacesAndNewlines)),
           url.scheme == "https" || url.scheme == "http", url.host != nil {
            return url
        }
        return defaultURL
    }

    let url: URL

    private static let cacheKey = "pushHandle"
    private static let cacheLifetime: TimeInterval = 7 * 24 * 3600

    private static let session: URLSession = {
        let config = URLSessionConfiguration.ephemeral
        config.timeoutIntervalForRequest = 8
        config.waitsForConnectivity = false
        return URLSession(configuration: config)
    }()

    private struct Cached: Codable {
        let relay: String
        let token: String
        let environment: String
        let handle: String
        let created: Date
    }

    private struct HandleRequest: Encodable {
        let apns_token: String
        let environment: String
    }

    private struct HandleResponse: Decodable {
        let push_handle: String
    }

    private enum Failure: Error {
        /// Network trouble, rate limit, or a server error: worth another try.
        case retryable
        /// The relay rejected the request itself: retrying won't help.
        case rejected
    }

    /// The handle for `token`, from the cache or the relay; nil if the relay couldn't be reached
    /// within `attempts` tries (1 s, 2 s, ... apart).
    func handle(token: String, environment: String, attempts: Int) async -> String? {
        if let cached = cached(token: token, environment: environment) { return cached }
        for attempt in 1...max(1, attempts) {
            do {
                let handle = try await fetch(token: token, environment: environment)
                store(Cached(
                    relay: url.absoluteString, token: token, environment: environment, handle: handle, created: .now))
                return handle
            } catch Failure.rejected {
                return nil
            } catch {
                if attempt == attempts || Task.isCancelled { return nil }
                try? await Task.sleep(for: .seconds(1 << (attempt - 1)))
                if Task.isCancelled { return nil }
            }
        }
        return nil
    }

    private func fetch(token: String, environment: String) async throws -> String {
        var request = URLRequest(url: url.appending(path: "v1/handles"))
        request.httpMethod = "POST"
        request.setValue("application/json", forHTTPHeaderField: "Content-Type")
        request.httpBody = try JSONEncoder().encode(HandleRequest(apns_token: token, environment: environment))
        let (data, response): (Data, URLResponse)
        do {
            (data, response) = try await Self.session.data(for: request)
        } catch {
            throw Failure.retryable
        }
        guard let status = (response as? HTTPURLResponse)?.statusCode else { throw Failure.retryable }
        switch status {
        case 200..<300:
            guard let body = try? JSONDecoder().decode(HandleResponse.self, from: data), !body.push_handle.isEmpty
            else { throw Failure.retryable }
            return body.push_handle
        case 429, 500...:
            throw Failure.retryable
        default:
            throw Failure.rejected
        }
    }

    private func cached(token: String, environment: String) -> String? {
        guard let data = UserDefaults.standard.data(forKey: Self.cacheKey),
              let cached = try? JSONDecoder().decode(Cached.self, from: data),
              cached.relay == url.absoluteString, cached.token == token, cached.environment == environment,
              Date.now.timeIntervalSince(cached.created) < Self.cacheLifetime
        else { return nil }
        return cached.handle
    }

    private func store(_ cached: Cached) {
        if let data = try? JSONEncoder().encode(cached) {
            UserDefaults.standard.set(data, forKey: Self.cacheKey)
        }
    }
}
