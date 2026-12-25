import CoreGraphics
import Foundation

/// One message on the `input` data channel (docs/protocol.md). Points are normalized to the video frame.
enum InputEvent {
    enum PointerPhase: String, Encodable {
        case down, move, up
    }

    /// Trackpad gesture phases (docs/protocol.md); the shed turns them into real scroll phases.
    enum ScrollPhase: String, Encodable {
        case began, changed, ended
        case momentumBegan = "momentum_began", momentum, momentumEnded = "momentum_ended"
    }

    enum Button: String, Encodable {
        case left, right
    }

    enum Key {
        case enter, backspace, tab, escape, left, right, up, down
        /// ⌦, and the navigation keys a phone keyboard lacks.
        case forwardDelete, home, end, pageUp, pageDown
        /// ⌘C / ⌘A on the shed.
        case copy, selectAll
        /// ⌘Tab and ⌘Space on a Mac (Ctrl on a Linux shed, which maps ⌘ to Ctrl).
        case switchApp, spotlight
        /// ⌘R: a sign-in page left open for hours may no longer react to clicks.
        case reload

        fileprivate var wire: (k: String, mods: [String]) {
            switch self {
            case .enter: ("enter", [])
            case .backspace: ("backspace", [])
            case .tab: ("tab", [])
            case .escape: ("escape", [])
            case .left: ("left", [])
            case .right: ("right", [])
            case .up: ("up", [])
            case .down: ("down", [])
            case .forwardDelete: ("delete", [])
            case .home: ("home", [])
            case .end: ("end", [])
            case .pageUp: ("pageup", [])
            case .pageDown: ("pagedown", [])
            case .copy: ("c", ["cmd"])
            case .selectAll: ("a", ["cmd"])
            case .switchApp: ("tab", ["cmd"])
            case .spotlight: ("space", ["cmd"])
            case .reload: ("r", ["cmd"])
            }
        }
    }

    case pointer(PointerPhase, CGPoint, Button = .left)
    /// `dx`/`dy` as fractions of the frame's width/height; positive `dy` scrolls the content down
    /// (like a trackpad swipe up).
    case scroll(at: CGPoint, dx: Double, dy: Double, phase: ScrollPhase? = nil)
    case text(String)
    /// Put on the shed's clipboard and pasted with ⌘V.
    case paste(String)
    /// A saved login; the shed types it only if the focused field is of this kind.
    case fill(String, ShedFocus.Field)
    /// A whole saved login; the shed types the username and/or password into the matching fields.
    case login(user: String, password: String, target: AutofillTarget? = nil)
    case onePassword(AutofillTarget)
    case key(Key)
    /// Any key the shed knows by name (`"z"`, `"f5"`, `"enter"`) with modifiers (`"cmd"`, `"shift"`,
    /// `"alt"`, `"ctrl"`): a real keyboard's shortcuts, sent as they are pressed.
    case keyCombo(String, mods: [String])
    /// This app can answer the passkey prompts of browsers on the shed.
    case passkeys
    case passkey(PasskeyAnswer)
    /// The human left the session: the shed ends it now instead of waiting for them to come back.
    case bye

    /// Pressed to copy on the shed: something should land on its clipboard.
    var isCopyKey: Bool {
        switch self {
        case .key(.copy): true
        case .keyCombo(let key, let mods):
            ["c", "x"].contains(key.lowercased()) && !Set(mods).isDisjoint(with: ["cmd", "ctrl"])
        default: false
        }
    }

    /// May copy on the shed: a copy key, or the click on a page's Copy button or a menu's Copy.
    var mayCopy: Bool {
        if case .pointer(.up, _, _) = self { return true }
        return isCopyKey
    }

    var json: String? {
        let data: Data?
        switch self {
        case .pointer(let phase, let point, let button):
            data = try? Self.encoder.encode(Pointer(
                phase: phase, x: Self.round(point.x), y: Self.round(point.y), button: button))
        case .scroll(let point, let dx, let dy, let phase):
            data = try? Self.encoder.encode(Scroll(
                x: Self.round(point.x), y: Self.round(point.y),
                dx: Self.round(dx), dy: Self.round(dy), phase: phase))
        case .text(let string):
            data = try? Self.encoder.encode(Text(s: string))
        case .paste(let string):
            data = try? Self.encoder.encode(Paste(s: string))
        case .fill(let string, let field):
            data = try? Self.encoder.encode(Fill(s: string, field: field.rawValue))
        case .login(let user, let password, let target):
            data = try? Self.encoder.encode(Login(user: user, s: password, target: target))
        case .onePassword(let target):
            data = try? Self.encoder.encode(OnePassword(target: target))
        case .key(let key):
            data = try? Self.encoder.encode(KeyPress(k: key.wire.k, mods: key.wire.mods))
        case .keyCombo(let key, let mods):
            data = try? Self.encoder.encode(KeyPress(k: key, mods: mods))
        case .passkeys:
            data = try? Self.encoder.encode(Passkeys())
        case .passkey(let answer):
            data = try? Self.encoder.encode(answer)
        case .bye:
            data = try? Self.encoder.encode(Bye())
        }
        return data.map { String(decoding: $0, as: UTF8.self) }
    }

    private static let encoder = JSONEncoder()

    /// 1e-4 of the frame is well below a pixel and keeps messages short.
    private static func round(_ value: CGFloat) -> Double {
        round(Double(value))
    }

    private static func round(_ value: Double) -> Double {
        (value * 10_000).rounded() / 10_000
    }

    private struct Pointer: Encodable {
        let t = "pointer"
        let phase: PointerPhase
        let x: Double
        let y: Double
        let button: Button
    }

    private struct Scroll: Encodable {
        let t = "scroll"
        let x: Double
        let y: Double
        let dx: Double
        let dy: Double
        let phase: ScrollPhase?
    }

    private struct Text: Encodable {
        let t = "text"
        let s: String
    }

    private struct Paste: Encodable {
        let t = "paste"
        let s: String
    }

    private struct Fill: Encodable {
        let t = "fill"
        let s: String
        let field: String
    }

    private struct Login: Encodable {
        let t = "login"
        let user: String
        let s: String
        let target: AutofillTarget?
    }

    private struct OnePassword: Encodable {
        let t = "onepassword"
        let target: AutofillTarget
    }

    private struct Passkeys: Encodable {
        let t = "passkeys"
    }

    private struct Bye: Encodable {
        let t = "bye"
    }

    private struct KeyPress: Encodable {
        let t = "key"
        let k: String
        let mods: [String]
    }
}
