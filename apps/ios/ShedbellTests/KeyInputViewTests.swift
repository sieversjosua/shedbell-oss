import XCTest
@testable import Shedbell

/// The hidden keyboard input: dragging on the space bar, and text a keyboard composes in stages.
@MainActor
final class KeyInputViewTests: XCTestCase {
    private var view: KeyInputView!
    private var keys: [InputEvent.Key] = []
    private var texts: [String] = []

    override func setUp() async throws {
        view = KeyInputView(frame: .zero)
        keys = []
        texts = []
        view.onKey = { [unowned self] in keys.append($0) }
        view.onText = { [unowned self] in texts.append($0) }
    }

    func testCanvasDefersFocusAndCancelsSupersededKeyboardRequests() async throws {
        let window = try XCTUnwrap(UIApplication.shared.connectedScenes
            .compactMap { ($0 as? UIWindowScene)?.keyWindow }.first)
        let input = try XCTUnwrap(view)
        window.addSubview(input)
        defer { input.removeFromSuperview() }
        let canvas = SessionCanvas.Coordinator()
        var changes: [Bool] = []
        input.onFocusChange = { changes.append($0) }

        canvas.setKeyboardActive(true, for: input)
        XCTAssertFalse(input.isFirstResponder, "Taking focus during updateUIView re-enters SwiftUI")
        canvas.setKeyboardActive(false, for: input)
        await nextMainTurn()
        XCTAssertEqual(changes, [], "A cancelled request must not flash the keyboard")

        canvas.setKeyboardActive(true, for: input)
        await nextMainTurn()
        XCTAssertTrue(input.isFirstResponder)
        canvas.setKeyboardActive(false, for: input)
        XCTAssertTrue(input.isFirstResponder)
        await nextMainTurn()
        XCTAssertFalse(input.isFirstResponder)
        XCTAssertEqual(changes, [true, false])
    }

    private func nextMainTurn() async {
        await withCheckedContinuation { continuation in
            DispatchQueue.main.async { continuation.resume() }
        }
    }

    func testDraggingSendsOneArrowPerStep() {
        let step = KeyInputView.cursorStep
        view.beginFloatingCursor(at: .zero)
        view.updateFloatingCursor(at: CGPoint(x: step.width * 2.5, y: 0))
        XCTAssertEqual(keys, [.right, .right])
        // The half step isn't lost: it counts toward the next arrow.
        view.updateFloatingCursor(at: CGPoint(x: step.width * 3, y: 0))
        XCTAssertEqual(keys, [.right, .right, .right])
        view.updateFloatingCursor(at: CGPoint(x: step.width * 2, y: -step.height))
        XCTAssertEqual(keys, [.right, .right, .right, .left, .up])
    }

    func testNothingMovesOutsideADrag() {
        view.updateFloatingCursor(at: CGPoint(x: 100, y: 100))
        view.beginFloatingCursor(at: .zero)
        view.endFloatingCursor()
        view.updateFloatingCursor(at: CGPoint(x: 100, y: 100))
        XCTAssertEqual(keys, [])
    }

    func testComposedTextGoesOutOnceWhenCommitted() {
        view.setMarkedText("に", selectedRange: NSRange(location: 1, length: 0))
        view.setMarkedText("にほん", selectedRange: NSRange(location: 3, length: 0))
        XCTAssertEqual(texts, [])
        XCTAssertEqual(view.markedTextRange.flatMap(view.text(in:)), "にほん")
        view.unmarkText()
        XCTAssertEqual(texts, ["にほん"])
        view.unmarkText()
        XCTAssertEqual(texts, ["にほん"])
        XCTAssertNil(view.markedTextRange)
    }

    func testAKeyboardCommittingByInsertingSendsItOnce() {
        view.setMarkedText("日本", selectedRange: NSRange(location: 2, length: 0))
        view.insertText("日本")
        view.unmarkText()
        XCTAssertEqual(texts, ["日本"])
    }
}
