import SwiftUI
import XCTest
@testable import Shedbell

/// A session connects before its screen is laid out, with the canvas of the last one. The screen
/// must then have that same canvas, or the session connects a second time.
@MainActor
final class ConnectOnceTests: XCTestCase {
    private let short = "Sign in"
    private let long = "Sign in to the example account so that the deployment can go on tonight"

    func testAPushConnectsOnce() async throws {
        for screen in Screen.all {
            let stage = try Stage(screen)
            for reason in [short, long] {
                let shed = FakeShed("a", requests: [request(reason)])
                SessionController.forgetCanvas()
                // From the inbox: the request is known.
                try await stage.show(SessionRoute(id: "r_1", shed: shed, request: request(reason)), on: shed)
                XCTAssertEqual(shed.viewports.count, 1)
                // From a push: only its ID is, until the shed has answered.
                try await stage.show(SessionRoute(id: "r_1", shed: shed), on: shed)
                XCTAssertEqual(shed.viewports.count, 2, "connected again: \(shed.viewports), \(screen), \(reason)")
            }
        }
    }

    /// The picture ends the questions whether the shed is there; the title and what the agent asks for still come.
    func testTheRequestLoadsEvenIfThePictureIsFaster() async throws {
        let shed = FakeShed("a", requests: [request(short)], delay: .milliseconds(50))
        let session = SessionController(route: SessionRoute(id: "r_1", shed: shed), shed: shed)
        defer { session.stop() }
        session.start(viewport: CGSize(width: 402, height: 705))
        session.didShowFirstFrame()
        XCTAssertEqual(session.phase, .live)
        XCTAssertNil(session.request)
        let deadline = ContinuousClock.now + .seconds(5)
        while session.request == nil, .now < deadline { try await Task.sleep(for: .milliseconds(10)) }
        XCTAssertEqual(session.request?.reason, short)
    }

    func testTheCanvasDoesNotDependOnTheTitle() async throws {
        for screen in Screen.all {
            let stage = try Stage(screen)
            for type in [DynamicTypeSize.large, .xxxLarge, .accessibility3] {
                var canvases: Set<String> = []
                for reason in [nil, short, long, "🔐 Anmelden für die Überprüfung", "サインインしてください", "سجّل الدخول"] {
                    let shed = FakeShed("a")
                    SessionController.forgetCanvas()
                    let route = SessionRoute(id: "r_1", shed: shed, request: reason.map { request($0) })
                    try await stage.show(route, on: shed, for: .zero, type: type)
                    canvases.formUnion(shed.viewports.map { "\($0.size)" })
                }
                XCTAssertEqual(canvases.count, 1, "\(canvases), \(screen), \(type)")
            }
        }
    }

    /// Another canvas than the last one: still connects again, with the right one.
    func testAnotherScreenConnectsAgain() async throws {
        let shed = FakeShed("a", requests: [request(short)])
        let route = SessionRoute(id: "r_1", shed: shed, request: request(short))
        SessionController.forgetCanvas()
        for screen in [Screen.all[0], Screen.all[1]] {
            try await Stage(screen).show(route, on: shed)
        }
        XCTAssertEqual(shed.viewports.count, 3)
        XCTAssertEqual(shed.viewports[0].size, shed.viewports[1].size, "the guess")
        XCTAssertNotEqual(shed.viewports[1].size, shed.viewports[2].size)
    }

    private func request(_ reason: String) -> HelpRequest {
        HelpRequest(id: "r_1", kind: .agent, status: .pending, reason: reason, app: "Chrome", agent: "Claude Code")
    }
}

private struct Screen {
    let size: CGSize
    let safeArea: UIEdgeInsets

    /// An unfolded iPhone Duo, then other iPhones, upright and sideways.
    static let all = [Screen(size: CGSize(width: 466, height: 678), safeArea: .zero)] + [
        (320, 568, 20, 0), (375, 667, 20, 0), (393, 852, 59, 34), (402, 874, 62, 34), (440, 956, 62, 34),
    ].flatMap { (width: CGFloat, height: CGFloat, top: CGFloat, bottom: CGFloat) in
        [
            Screen(size: CGSize(width: width, height: height), safeArea: UIEdgeInsets(top: top, left: 0, bottom: bottom, right: 0)),
            Screen(size: CGSize(width: height, height: width), safeArea: bottom == 0 ? .zero : UIEdgeInsets(top: 0, left: top, bottom: 21, right: top)),
        ]
    }
}

/// Shows sessions with the size and safe area of a screen, whichever phone the tests run on: well
/// inside a larger window, out of reach of that phone's own safe area.
@MainActor
private final class Stage {
    private let screen: Screen
    private let window: UIWindow
    private let container = UIViewController()
    private static let margin: CGFloat = 150

    init(_ screen: Screen) throws {
        self.screen = screen
        let scene = try XCTUnwrap(UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }.first)
        window = UIWindow(windowScene: scene)
        window.frame = CGRect(origin: .zero, size: screen.size).insetBy(dx: -Self.margin, dy: -Self.margin)
        window.rootViewController = container
        window.isHidden = false
    }

    /// Opens a session as the app does, shows its screen long enough for the shed to answer, and closes it.
    func show(_ route: SessionRoute, on shed: FakeShed, for time: Duration = .milliseconds(30), type: DynamicTypeSize = .large) async throws {
        let model = AppModel(store: ShedStore(inMemory: []), client: { _ in shed })
        let session = SessionController(route: route, shed: shed)
        session.startEarly()
        let view = UIHostingController(rootView: AnyView(SessionView(session: session)
            .environmentObject(model)
            .environment(\.dynamicTypeSize, type)
            .environment(\.verticalSizeClass, screen.size.width > screen.size.height ? .compact : .regular)))
        view.additionalSafeAreaInsets = screen.safeArea
        container.addChild(view)
        view.view.frame = container.view.bounds.insetBy(dx: Self.margin, dy: Self.margin)
        container.view.addSubview(view.view)
        view.didMove(toParent: container)
        window.layoutIfNeeded()
        XCTAssertEqual(view.view.safeAreaInsets, screen.safeArea)
        try await Task.sleep(for: time)
        window.layoutIfNeeded()
        session.stop()
        // Gone before it leaves the window, where it would be laid out once more, in another size.
        view.rootView = AnyView(EmptyView())
        window.layoutIfNeeded()
        view.willMove(toParent: nil)
        view.view.removeFromSuperview()
        view.removeFromParent()
    }
}
