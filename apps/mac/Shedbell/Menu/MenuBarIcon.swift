import AppKit
import SwiftUI

/// The Shedbell mark (design/logo/shedbell-mark.svg) drawn as a template image, so the menu bar
/// tints it for light/dark/accent and dims it when disabled. Drawn, not rasterized: crisp at any scale.
enum MenuBarIcon {
    static let regular = make(alpha: 1)
    static let dimmed = make(alpha: 0.4)

    private static func make(alpha: CGFloat) -> NSImage {
        let size = NSSize(width: 18, height: 18)
        let image = NSImage(size: size, flipped: true) { rect in
            // Mark coordinates live in a 100×100 box; its ink spans x 14–83, y 16–84.
            let scale = min(rect.width / 69, rect.height / 68)
            let offset = CGPoint(x: (rect.width - 69 * scale) / 2 - 14 * scale, y: (rect.height - 68 * scale) / 2 - 16 * scale)
            let transform = NSAffineTransform()
            transform.translateX(by: offset.x, yBy: offset.y)
            transform.scale(by: scale)
            transform.concat()

            NSColor.black.withAlphaComponent(alpha).setFill()
            NSColor.black.withAlphaComponent(alpha).setStroke()
            let shed = NSBezierPath()
            shed.move(to: NSPoint(x: 18, y: 50))
            shed.line(to: NSPoint(x: 68, y: 34))
            shed.line(to: NSPoint(x: 68, y: 80))
            shed.line(to: NSPoint(x: 18, y: 80))
            shed.close()
            shed.lineWidth = 8
            shed.lineJoinStyle = .round
            shed.fill()
            shed.stroke()
            // The gap between dot and roof, as in the app icon.
            NSGraphicsContext.current?.compositingOperation = .clear
            NSBezierPath(ovalIn: NSRect(x: 72 - 14, y: 27 - 14, width: 28, height: 28)).fill()
            NSGraphicsContext.current?.compositingOperation = .sourceOver
            NSBezierPath(ovalIn: NSRect(x: 72 - 10.5, y: 27 - 10.5, width: 21, height: 21)).fill()
            return true
        }
        image.isTemplate = true
        return image
    }
}
