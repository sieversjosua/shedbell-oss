import UIKit
import UniformTypeIdentifiers

/// Invisible first responder that raises the system keyboard and turns typing into input events.
/// There is no text storage and every text "smartness" is off, so keystrokes pass through as typed.
/// It is a UITextInput rather than a plain UIKeyInput for the keyboard's own trackpad gesture:
/// holding the space bar and dragging sends arrow keys.
final class KeyInputView: UIView, UITextInput {
    var onText: @MainActor (String) -> Void = { _ in }
    /// Pasted text; sent as a real paste on the shed (fields like split code inputs expect one).
    var onPaste: @MainActor (String) -> Void = { _ in }
    var onKey: @MainActor (InputEvent.Key) -> Void = { _ in }
    var onFocusChange: @MainActor (Bool) -> Void = { _ in }
    /// The login button above the keyboard (see `LoginFill`).
    var onLogin: @MainActor () -> Void = {}

    /// What the login button offers; nil shows the plain key.
    var loginOffer: LoginFill.Offer? {
        didSet {
            guard loginOffer != oldValue else { return }
            accessoryBar.show(loginOffer)
            // With the keyboard already up, a code from Messages or Mail shows right above it.
            let kind: UITextContentType? = if case .enterCode = loginOffer { .oneTimeCode } else { nil }
            if kind != textContentType {
                textContentType = kind
                if isFirstResponder { reloadInputViews() }
            }
        }
    }

    private lazy var accessoryBar = KeyboardAccessoryBar(keyInput: self)

    /// Finger travel per arrow key while dragging on the space bar: about a character, and a line.
    static let cursorStep = CGSize(width: 10, height: 20)
    private var cursorAnchor: CGPoint?
    /// Text a multi-stage keyboard is still composing; it goes to the shed once committed.
    private var marked = ""
    private lazy var textTokenizer = UITextInputStringTokenizer(textInput: self)

    // MARK: UITextInputTraits

    var autocorrectionType: UITextAutocorrectionType = .no
    var autocapitalizationType: UITextAutocapitalizationType = .none
    var spellCheckingType: UITextSpellCheckingType = .no
    var smartQuotesType: UITextSmartQuotesType = .no
    var smartDashesType: UITextSmartDashesType = .no
    var smartInsertDeleteType: UITextSmartInsertDeleteType = .no
    var inlinePredictionType: UITextInlinePredictionType = .no
    var keyboardType: UIKeyboardType = .default
    var textContentType: UITextContentType?
    var keyboardAppearance: UIKeyboardAppearance = .light
    var returnKeyType: UIReturnKeyType = .default

    override init(frame: CGRect) {
        super.init(frame: frame)
        // A focus target for VoiceOver (and UI tests) while the keyboard types into the shed.
        isAccessibilityElement = true
        accessibilityLabel = "Typing goes to the shed"
        accessibilityIdentifier = "shedKeyInput"
        pasteConfiguration = UIPasteConfiguration(acceptableTypeIdentifiers: [
            UTType.plainText.identifier, UTType.utf8PlainText.identifier, UTType.text.identifier,
        ])
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) is not supported") }

    // MARK: First responder

    override var canBecomeFirstResponder: Bool { true }
    override var inputAccessoryView: UIView? { accessoryBar }

    override func becomeFirstResponder() -> Bool {
        let became = super.becomeFirstResponder()
        if became { onFocusChange(true) }
        return became
    }

    override func resignFirstResponder() -> Bool {
        let resigned = super.resignFirstResponder()
        if resigned {
            accessoryBar.showArrows(false)
            onFocusChange(false)
        }
        return resigned
    }

    // MARK: UIKeyInput

    /// Always true so the keyboard keeps sending backspace.
    var hasText: Bool { true }

    func insertText(_ text: String) {
        marked = ""
        var run = ""
        func flush() {
            if !run.isEmpty { onText(run) }
            run = ""
        }
        for character in text {
            switch character {
            case "\n", "\r", "\r\n":
                flush()
                onKey(.enter)
            case "\t":
                flush()
                onKey(.tab)
            default:
                run.append(character)
            }
        }
        flush()
    }

    func deleteBackward() {
        onKey(.backspace)
    }

    // MARK: Space bar trackpad

    func beginFloatingCursor(at point: CGPoint) {
        cursorAnchor = point
    }

    func updateFloatingCursor(at point: CGPoint) {
        guard var anchor = cursorAnchor else { return }
        let columns = Int((point.x - anchor.x) / Self.cursorStep.width)
        let lines = Int((point.y - anchor.y) / Self.cursorStep.height)
        for _ in 0..<abs(columns) { onKey(columns < 0 ? .left : .right) }
        for _ in 0..<abs(lines) { onKey(lines < 0 ? .up : .down) }
        anchor.x += CGFloat(columns) * Self.cursorStep.width
        anchor.y += CGFloat(lines) * Self.cursorStep.height
        cursorAnchor = anchor
    }

    func endFloatingCursor() {
        cursorAnchor = nil
    }

    // MARK: UITextInput

    // The document iOS sees: only the text being composed, the caret always at its end.

    var inputDelegate: UITextInputDelegate?
    var markedTextStyle: [NSAttributedString.Key: Any]?
    var tokenizer: UITextInputTokenizer { textTokenizer }

    var beginningOfDocument: UITextPosition { DocumentPosition(0) }
    var endOfDocument: UITextPosition { DocumentPosition(marked.utf16.count) }

    var selectedTextRange: UITextRange? {
        get { DocumentRange(marked.utf16.count, marked.utf16.count) }
        set {}
    }

    var markedTextRange: UITextRange? {
        marked.isEmpty ? nil : DocumentRange(0, marked.utf16.count)
    }

    func setMarkedText(_ markedText: String?, selectedRange: NSRange) {
        marked = markedText ?? ""
    }

    func unmarkText() {
        guard !marked.isEmpty else { return }
        insertText(marked)
    }

    func text(in range: UITextRange) -> String? {
        guard let range = range as? DocumentRange else { return nil }
        let units = Array(marked.utf16)
        let lower = max(range.lower, 0), upper = min(range.upper, units.count)
        return lower < upper ? String(decoding: units[lower..<upper], as: UTF16.self) : ""
    }

    func replace(_ range: UITextRange, withText text: String) {
        insertText(text)
    }

    func textRange(from fromPosition: UITextPosition, to toPosition: UITextPosition) -> UITextRange? {
        guard let from = fromPosition as? DocumentPosition, let to = toPosition as? DocumentPosition else { return nil }
        return DocumentRange(min(from.offset, to.offset), max(from.offset, to.offset))
    }

    func position(from position: UITextPosition, offset: Int) -> UITextPosition? {
        guard let position = position as? DocumentPosition else { return nil }
        let moved = position.offset + offset
        return (0...marked.utf16.count).contains(moved) ? DocumentPosition(moved) : nil
    }

    func position(from position: UITextPosition, in direction: UITextLayoutDirection, offset: Int) -> UITextPosition? {
        self.position(from: position, offset: direction == .left || direction == .up ? -offset : offset)
    }

    func compare(_ position: UITextPosition, to other: UITextPosition) -> ComparisonResult {
        let lhs = (position as? DocumentPosition)?.offset ?? 0, rhs = (other as? DocumentPosition)?.offset ?? 0
        return lhs < rhs ? .orderedAscending : lhs > rhs ? .orderedDescending : .orderedSame
    }

    func offset(from: UITextPosition, to toPosition: UITextPosition) -> Int {
        ((toPosition as? DocumentPosition)?.offset ?? 0) - ((from as? DocumentPosition)?.offset ?? 0)
    }

    func position(within range: UITextRange, farthestIn direction: UITextLayoutDirection) -> UITextPosition? {
        direction == .left || direction == .up ? range.start : range.end
    }

    func characterRange(byExtending position: UITextPosition, in direction: UITextLayoutDirection) -> UITextRange? {
        textRange(from: position, to: position)
    }

    func baseWritingDirection(for position: UITextPosition, in direction: UITextStorageDirection) -> NSWritingDirection {
        .natural
    }

    func setBaseWritingDirection(_ writingDirection: NSWritingDirection, for range: UITextRange) {}

    func firstRect(for range: UITextRange) -> CGRect { bounds }
    func caretRect(for position: UITextPosition) -> CGRect { bounds }
    func selectionRects(for range: UITextRange) -> [UITextSelectionRect] { [] }
    func closestPosition(to point: CGPoint) -> UITextPosition? { endOfDocument }
    func closestPosition(to point: CGPoint, within range: UITextRange) -> UITextPosition? { range.end }
    func characterRange(at point: CGPoint) -> UITextRange? { nil }

    // MARK: Hardware keyboard

    override var keyCommands: [UIKeyCommand]? {
        let keys: [(String, InputEvent.Key)] = [
            (UIKeyCommand.inputLeftArrow, .left), (UIKeyCommand.inputRightArrow, .right),
            (UIKeyCommand.inputUpArrow, .up), (UIKeyCommand.inputDownArrow, .down),
            (UIKeyCommand.inputEscape, .escape),
            (UIKeyCommand.inputHome, .home), (UIKeyCommand.inputEnd, .end),
            (UIKeyCommand.inputPageUp, .pageUp), (UIKeyCommand.inputPageDown, .pageDown),
            (UIKeyCommand.inputDelete, .forwardDelete),
        ]
        return keys.map { input, _ in
            let command = UIKeyCommand(input: input, modifierFlags: [], action: #selector(hardwareKey(_:)))
            command.wantsPriorityOverSystemBehavior = true
            return command
        }
    }

    @objc private func hardwareKey(_ command: UIKeyCommand) {
        switch command.input {
        case UIKeyCommand.inputLeftArrow: onKey(.left)
        case UIKeyCommand.inputRightArrow: onKey(.right)
        case UIKeyCommand.inputUpArrow: onKey(.up)
        case UIKeyCommand.inputDownArrow: onKey(.down)
        case UIKeyCommand.inputEscape: onKey(.escape)
        case UIKeyCommand.inputHome: onKey(.home)
        case UIKeyCommand.inputEnd: onKey(.end)
        case UIKeyCommand.inputPageUp: onKey(.pageUp)
        case UIKeyCommand.inputPageDown: onKey(.pageDown)
        case UIKeyCommand.inputDelete: onKey(.forwardDelete)
        default: break
        }
    }

    // MARK: Paste

    /// Cmd-V and the edit menu: user-initiated, so reading the pasteboard shows no prompt.
    override func paste(_ sender: Any?) {
        if let string = UIPasteboard.general.string, !string.isEmpty { onPaste(string) }
    }

    override func canPerformAction(_ action: Selector, withSender sender: Any?) -> Bool {
        if action == #selector(paste(_:)) { return UIPasteboard.general.hasStrings }
        return super.canPerformAction(action, withSender: sender)
    }

    /// The accessory bar's UIPasteControl delivers here, also without a permission prompt.
    override func paste(itemProviders: [NSItemProvider]) {
        guard let provider = itemProviders.first(where: { $0.canLoadObject(ofClass: NSString.self) }) else { return }
        _ = provider.loadObject(ofClass: NSString.self) { [weak self] object, _ in
            guard let string = object as? NSString, string.length > 0 else { return }
            let text = string as String
            Task { @MainActor in self?.onPaste(text) }
        }
    }
}

private final class DocumentPosition: UITextPosition {
    let offset: Int
    init(_ offset: Int) { self.offset = offset }
}

private final class DocumentRange: UITextRange {
    let lower: Int
    let upper: Int
    init(_ lower: Int, _ upper: Int) {
        self.lower = lower
        self.upper = upper
    }
    override var isEmpty: Bool { lower == upper }
    override var start: UITextPosition { DocumentPosition(lower) }
    override var end: UITextPosition { DocumentPosition(upper) }
}
