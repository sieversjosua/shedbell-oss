// Tiny input/AX helper (needs Accessibility trust for the calling terminal).
//   sim-input front <pid>                 make the app frontmost
//   sim-input raise <pid> <title-substr>  raise a window by title
//   sim-input move x y | click x y | drag x1 y1 x2 y2 [steps] [ms] | type "text" | key <keycode>
import AppKit
import ApplicationServices
let a = CommandLine.arguments
func post(_ type: CGEventType, _ p: CGPoint) {
    CGEvent(mouseEventSource: nil, mouseType: type, mouseCursorPosition: p, mouseButton: .left)?.post(tap: .cghidEventTap)
}
func pt(_ i: Int) -> CGPoint { CGPoint(x: Double(a[i])!, y: Double(a[i + 1])!) }
switch a[1] {
case "front":
    let app = AXUIElementCreateApplication(pid_t(a[2])!)
    let r = AXUIElementSetAttributeValue(app, kAXFrontmostAttribute as CFString, kCFBooleanTrue)
    print("front", r.rawValue)
case "raise":
    let app = AXUIElementCreateApplication(pid_t(a[2])!)
    var v: CFTypeRef?
    AXUIElementCopyAttributeValue(app, kAXWindowsAttribute as CFString, &v)
    for w in (v as? [AXUIElement]) ?? [] {
        var t: CFTypeRef?
        AXUIElementCopyAttributeValue(w, kAXTitleAttribute as CFString, &t)
        if let s = t as? String, s.contains(a[3]) {
            AXUIElementSetAttributeValue(app, kAXFrontmostAttribute as CFString, kCFBooleanTrue)
            AXUIElementSetAttributeValue(w, kAXMainAttribute as CFString, kCFBooleanTrue)
            print("raise", AXUIElementPerformAction(w, kAXRaiseAction as CFString).rawValue, s)
        }
    }
case "raiseidx":
    let app = AXUIElementCreateApplication(pid_t(a[2])!)
    var v: CFTypeRef?
    AXUIElementCopyAttributeValue(app, kAXWindowsAttribute as CFString, &v)
    let ws = (v as? [AXUIElement]) ?? []
    let w = ws[Int(a[3])!]
    AXUIElementSetAttributeValue(app, kAXFrontmostAttribute as CFString, kCFBooleanTrue)
    AXUIElementSetAttributeValue(w, kAXMainAttribute as CFString, kCFBooleanTrue)
    print("raise", AXUIElementPerformAction(w, kAXRaiseAction as CFString).rawValue)
case "setpos":  // setpos <pid> <idx> x y
    let app = AXUIElementCreateApplication(pid_t(a[2])!)
    var v: CFTypeRef?
    AXUIElementCopyAttributeValue(app, kAXWindowsAttribute as CFString, &v)
    let w = ((v as? [AXUIElement]) ?? [])[Int(a[3])!]
    var p = pt(4); let val = AXValueCreate(.cgPoint, &p)!
    print("setpos", AXUIElementSetAttributeValue(w, kAXPositionAttribute as CFString, val).rawValue)
case "focuswin":  // focuswin <pid> <title-substr>
    let app = AXUIElementCreateApplication(pid_t(a[2])!)
    var v: CFTypeRef?
    AXUIElementCopyAttributeValue(app, kAXWindowsAttribute as CFString, &v)
    for w in (v as? [AXUIElement]) ?? [] {
        var t: CFTypeRef?
        AXUIElementCopyAttributeValue(w, kAXTitleAttribute as CFString, &t)
        if let s = t as? String, s.contains(a[3]) {
            print("front", AXUIElementSetAttributeValue(app, kAXFrontmostAttribute as CFString, kCFBooleanTrue).rawValue,
                  "focused", AXUIElementSetAttributeValue(app, kAXFocusedWindowAttribute as CFString, w).rawValue,
                  "main", AXUIElementSetAttributeValue(w, kAXMainAttribute as CFString, kCFBooleanTrue).rawValue,
                  "raise", AXUIElementPerformAction(w, kAXRaiseAction as CFString).rawValue, s)
        }
    }
case "wininfo":
    let app = AXUIElementCreateApplication(pid_t(a[2])!)
    var v: CFTypeRef?
    AXUIElementCopyAttributeValue(app, kAXWindowsAttribute as CFString, &v)
    for (i, w) in ((v as? [AXUIElement]) ?? []).enumerated() {
        var t: CFTypeRef?, m: CFTypeRef?, d: CFTypeRef?
        AXUIElementCopyAttributeValue(w, kAXTitleAttribute as CFString, &t)
        AXUIElementCopyAttributeValue(w, kAXMainAttribute as CFString, &m)
        AXUIElementCopyAttributeValue(w, kAXDocumentAttribute as CFString, &d)
        print(i, t as? String ?? "-", "main:", (m as? Bool) ?? false, d as? String ?? "")
    }
case "closewin":  // closewin <pid> <idx>
    let app = AXUIElementCreateApplication(pid_t(a[2])!)
    var v: CFTypeRef?
    AXUIElementCopyAttributeValue(app, kAXWindowsAttribute as CFString, &v)
    let w = ((v as? [AXUIElement]) ?? [])[Int(a[3])!]
    var b: CFTypeRef?
    AXUIElementCopyAttributeValue(w, kAXCloseButtonAttribute as CFString, &b)
    if let b { print("close", AXUIElementPerformAction(b as! AXUIElement, kAXPressAction as CFString).rawValue) }
case "menu":  // menu <pid> <menuTitle> <itemSubstr>
    let app = AXUIElementCreateApplication(pid_t(a[2])!)
    var bar: CFTypeRef?
    AXUIElementCopyAttributeValue(app, kAXMenuBarAttribute as CFString, &bar)
    var menus: CFTypeRef?
    AXUIElementCopyAttributeValue(bar as! AXUIElement, kAXChildrenAttribute as CFString, &menus)
    for m in (menus as? [AXUIElement]) ?? [] {
        var t: CFTypeRef?
        AXUIElementCopyAttributeValue(m, kAXTitleAttribute as CFString, &t)
        guard (t as? String) == a[3] else { continue }
        var sub: CFTypeRef?
        AXUIElementCopyAttributeValue(m, kAXChildrenAttribute as CFString, &sub)
        var items: CFTypeRef?
        AXUIElementCopyAttributeValue(((sub as? [AXUIElement]) ?? [])[0], kAXChildrenAttribute as CFString, &items)
        for it in (items as? [AXUIElement]) ?? [] {
            var it_t: CFTypeRef?
            AXUIElementCopyAttributeValue(it, kAXTitleAttribute as CFString, &it_t)
            if let s = it_t as? String, s.contains(a[4]) { print("press", s, AXUIElementPerformAction(it, kAXPressAction as CFString).rawValue); exit(0) }
        }
        print("item not found in", a[3])
    }
case "where":
    print(CGEvent(source: nil)?.location ?? .zero)
case "move": post(.mouseMoved, pt(2))
case "click":
    let p = pt(2); post(.mouseMoved, p); usleep(60_000); post(.leftMouseDown, p); usleep(70_000); post(.leftMouseUp, p)
case "drag":
    let p1 = pt(2), p2 = pt(4); let steps = a.count > 6 ? Int(a[6])! : 30; let ms = a.count > 7 ? UInt32(a[7])! : 8
    post(.mouseMoved, p1); usleep(80_000); post(.leftMouseDown, p1); usleep(80_000)
    for i in 1...steps {
        let t = Double(i) / Double(steps)
        post(.leftMouseDragged, CGPoint(x: p1.x + (p2.x - p1.x) * t, y: p1.y + (p2.y - p1.y) * t)); usleep(ms * 1000)
    }
    usleep(80_000); post(.leftMouseUp, p2)
case "type":
    for ch in a[2].utf16 {
        var c = ch
        let d = CGEvent(keyboardEventSource: nil, virtualKey: 0, keyDown: true)!; d.keyboardSetUnicodeString(stringLength: 1, unicodeString: &c); d.post(tap: .cghidEventTap)
        let u = CGEvent(keyboardEventSource: nil, virtualKey: 0, keyDown: false)!; u.keyboardSetUnicodeString(stringLength: 1, unicodeString: &c); u.post(tap: .cghidEventTap)
        usleep(40_000)
    }
case "key":
    let k = CGKeyCode(a[2])!
    CGEvent(keyboardEventSource: nil, virtualKey: k, keyDown: true)?.post(tap: .cghidEventTap); usleep(40_000)
    CGEvent(keyboardEventSource: nil, virtualKey: k, keyDown: false)?.post(tap: .cghidEventTap)
default: print("unknown")
}
