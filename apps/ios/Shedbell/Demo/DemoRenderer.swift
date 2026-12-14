import CoreVideo
import UIKit

/// Draws a `DemoPage` into BGRA pixel buffers at 2x, like a Retina Mac window. The buffers take
/// the same path as decoded video (`PlayoutBuffer` → `VideoLayerView`).
///
/// Not thread-safe: use from one queue. UIKit drawing (strings, paths, symbols) is safe off main.
final class DemoRenderer {
    static let scale: CGFloat = 2

    private var pool: CVPixelBufferPool?
    private let colorSpace = CGColorSpace(name: CGColorSpace.sRGB) ?? CGColorSpaceCreateDeviceRGB()

    func render(_ page: DemoPage, caretVisible: Bool) -> CVPixelBuffer? {
        guard let pixelBuffer = makeBuffer() else { return nil }
        CVPixelBufferLockBaseAddress(pixelBuffer, [])
        defer { CVPixelBufferUnlockBaseAddress(pixelBuffer, []) }
        guard let context = CGContext(
            data: CVPixelBufferGetBaseAddress(pixelBuffer),
            width: CVPixelBufferGetWidth(pixelBuffer), height: CVPixelBufferGetHeight(pixelBuffer),
            bitsPerComponent: 8, bytesPerRow: CVPixelBufferGetBytesPerRow(pixelBuffer), space: colorSpace,
            bitmapInfo: CGImageAlphaInfo.premultipliedFirst.rawValue | CGBitmapInfo.byteOrder32Little.rawValue)
        else { return nil }
        // UIKit's top-left origin, in points.
        context.translateBy(x: 0, y: CGFloat(CVPixelBufferGetHeight(pixelBuffer)))
        context.scaleBy(x: Self.scale, y: -Self.scale)
        UIGraphicsPushContext(context)
        defer { UIGraphicsPopContext() }
        DemoPageDrawing(page: page, caretVisible: caretVisible, context: context).draw()
        return pixelBuffer
    }

    private func makeBuffer() -> CVPixelBuffer? {
        if pool == nil {
            let attributes: [CFString: Any] = [
                kCVPixelBufferPixelFormatTypeKey: kCVPixelFormatType_32BGRA,
                kCVPixelBufferWidthKey: Int(DemoPage.windowSize.width * Self.scale),
                kCVPixelBufferHeightKey: Int(DemoPage.windowSize.height * Self.scale),
                kCVPixelBufferIOSurfacePropertiesKey: [:] as [CFString: Any],
                kCVPixelBufferCGBitmapContextCompatibilityKey: true,
            ]
            CVPixelBufferPoolCreate(kCFAllocatorDefault, nil, attributes as CFDictionary, &pool)
        }
        guard let pool else { return nil }
        var buffer: CVPixelBuffer?
        CVPixelBufferPoolCreatePixelBuffer(kCFAllocatorDefault, pool, &buffer)
        if let buffer {
            CVBufferSetAttachment(buffer, kCVImageBufferCGColorSpaceKey, colorSpace, .shouldPropagate)
        }
        return buffer
    }
}

/// One frame's drawing. Coordinates are window points; the page part is offset by chrome and scroll.
private struct DemoPageDrawing {
    let page: DemoPage
    let caretVisible: Bool
    let context: CGContext

    private struct Brand {
        let name: String
        let url: String
        let symbol: String
        let accent: UIColor
        let accentHover: UIColor
    }

    private var brand: Brand {
        switch page.scenario {
        case .signIn:
            Brand(name: "Quarry", url: "quarry.dev/login/oauth/authorize?client=claude-code",
                  symbol: "square.stack.3d.up.fill", accent: Palette.ink, accentHover: UIColor(white: 0.24, alpha: 1))
        case .deviceCode:
            Brand(name: "Nimbus", url: "nimbus.cloud/device?user_code=pending",
                  symbol: "cloud.fill", accent: UIColor(red: 0.20, green: 0.32, blue: 0.82, alpha: 1),
                  accentHover: UIColor(red: 0.16, green: 0.26, blue: 0.70, alpha: 1))
        }
    }

    private enum Palette {
        static let ink = UIColor(red: 0.12, green: 0.14, blue: 0.16, alpha: 1)
        static let secondary = UIColor(red: 0.35, green: 0.39, blue: 0.43, alpha: 1)
        static let tertiary = UIColor(red: 0.55, green: 0.58, blue: 0.62, alpha: 1)
        static let border = UIColor(red: 0.82, green: 0.85, blue: 0.88, alpha: 1)
        static let pageBackground = UIColor(red: 0.965, green: 0.973, blue: 0.98, alpha: 1)
        static let link = UIColor(red: 0.04, green: 0.41, blue: 0.85, alpha: 1)
        static let focus = UIColor(red: 0.04, green: 0.45, blue: 0.95, alpha: 1)
        static let selection = UIColor(red: 0.71, green: 0.84, blue: 1.0, alpha: 1)
        static let danger = UIColor(red: 0.81, green: 0.13, blue: 0.18, alpha: 1)
        static let success = UIColor(red: 0.10, green: 0.50, blue: 0.22, alpha: 1)
        static let chrome = UIColor(red: 0.87, green: 0.88, blue: 0.90, alpha: 1)
        static let hint = UIColor(red: 0.93, green: 0.94, blue: 0.95, alpha: 1)
    }

    func draw() {
        let size = DemoPage.windowSize
        Palette.pageBackground.setFill()
        UIRectFill(CGRect(origin: .zero, size: size))

        context.saveGState()
        context.clip(to: CGRect(x: 0, y: DemoPage.chromeHeight, width: size.width, height: DemoPage.viewportHeight))
        context.translateBy(x: 0, y: DemoPage.chromeHeight - page.scrollY)
        drawStep()
        drawFooter()
        context.restoreGState()

        drawChrome()
    }

    // MARK: - Browser chrome

    private func drawChrome() {
        let width = DemoPage.windowSize.width
        let height = DemoPage.chromeHeight
        Palette.chrome.setFill()
        UIRectFill(CGRect(x: 0, y: 0, width: width, height: height))
        UIColor(white: 0.74, alpha: 1).setFill()
        UIRectFill(CGRect(x: 0, y: height - 0.5, width: width, height: 0.5))

        let lights: [UIColor] = [
            UIColor(red: 1.0, green: 0.37, blue: 0.34, alpha: 1),
            UIColor(red: 1.0, green: 0.74, blue: 0.18, alpha: 1),
            UIColor(red: 0.16, green: 0.78, blue: 0.25, alpha: 1),
        ]
        for (index, color) in lights.enumerated() {
            color.setFill()
            UIBezierPath(ovalIn: CGRect(x: 14 + CGFloat(index) * 20, y: height / 2 - 6, width: 12, height: 12)).fill()
        }

        let omnibox = CGRect(x: 80, y: 7, width: width - 92, height: 26)
        UIColor.white.setFill()
        UIBezierPath(roundedRect: omnibox, cornerRadius: 13).fill()
        symbol("lock.fill", size: 10, color: Palette.secondary, center: CGPoint(x: omnibox.minX + 15, y: omnibox.midY))

        // "Demo" tag: the window is simulated on this iPhone.
        let tag = CGRect(x: omnibox.maxX - 48, y: omnibox.midY - 8, width: 42, height: 16)
        if !DemoCapture.enabled {
            Palette.ink.setFill()
            UIBezierPath(roundedRect: tag, cornerRadius: 8).fill()
            text("DEMO", in: tag.offsetBy(dx: 0, dy: 2.5), font: .systemFont(ofSize: 9, weight: .bold),
                 color: .white, alignment: .center, kern: 0.6)
        }

        let urlRect = CGRect(x: omnibox.minX + 26, y: omnibox.midY - 8, width: tag.minX - omnibox.minX - 32, height: 16)
        let host = brand.url.split(separator: "/").first.map(String.init) ?? brand.url
        let url = NSMutableAttributedString(
            string: brand.url,
            attributes: [.font: UIFont.systemFont(ofSize: 12), .foregroundColor: Palette.tertiary,
                         .paragraphStyle: paragraph(.left, truncating: true)])
        url.addAttribute(.foregroundColor, value: Palette.ink, range: NSRange(location: 0, length: (host as NSString).length))
        url.draw(with: urlRect, options: [.usesLineFragmentOrigin, .truncatesLastVisibleLine], context: nil)
    }

    // MARK: - Steps

    private var x: CGFloat { DemoPage.columnX }
    private var width: CGFloat { DemoPage.columnWidth }

    private func drawStep() {
        switch page.step {
        case .signIn: drawSignIn()
        case .authorize: drawAuthorize()
        case .signedIn: drawSignedIn()
        case .confirm: drawConfirm()
        case .code: drawCode()
        case .cancelled: drawCancelled()
        }
    }

    private func drawSignIn() {
        logo(at: CGPoint(x: DemoPage.windowSize.width / 2, y: 64))
        title("Sign in to \(brand.name)", y: 104)
        subtitle("to continue to Claude Code", y: 138)

        card(CGRect(x: x, y: 180, width: width, height: 252))
        label("Email address", y: 204)
        field(.emailField, placeholder: "you@example.com")
        label("Password", y: 280)
        link("Forgot password?", element: .forgotPassword, alignment: .right)
        field(.passwordField, placeholder: "")
        if let error = page.error {
            symbol("exclamationmark.circle.fill", size: 11, color: Palette.danger,
                   center: CGPoint(x: DemoPage.innerX + 6, y: 352))
            text(error, in: CGRect(x: DemoPage.innerX + 16, y: 344, width: DemoPage.innerWidth - 16, height: 16),
                 font: .systemFont(ofSize: 12, weight: .medium), color: Palette.danger)
        }
        button(.signIn, title: "Sign in", primary: true)

        text("New to \(brand.name)?", in: CGRect(x: x, y: 454, width: 176, height: 20),
             font: .systemFont(ofSize: 13), color: Palette.secondary, alignment: .right)
        link("Create an account", element: .createAccount, alignment: .left, size: 13)

        hint(page.notice ?? "Demo page: any email and password work.", y: 496)
    }

    private func drawAuthorize() {
        let midX = DemoPage.windowSize.width / 2
        logo(at: CGPoint(x: midX - 54, y: 64))
        tile(center: CGPoint(x: midX + 54, y: 64), symbol: "terminal.fill", color: Palette.ink)
        for index in 0..<5 {
            Palette.border.setFill()
            UIBezierPath(ovalIn: CGRect(x: midX - 18 + CGFloat(index) * 8, y: 62, width: 4, height: 4)).fill()
        }
        title("Authorize Claude Code", y: 104)
        subtitle("Signed in as \(page.email.isEmpty ? "you" : page.email)", y: 138)

        card(CGRect(x: x, y: 180, width: width, height: 164))
        text("Claude Code on MacBook Pro would like to:", in: CGRect(x: DemoPage.innerX, y: 198, width: DemoPage.innerWidth, height: 18),
             font: .systemFont(ofSize: 13, weight: .semibold), color: Palette.ink)
        let permissions = [
            ("book.closed", "Read and write your repositories"),
            ("arrow.triangle.pull", "Open pull requests"),
            ("person.crop.circle", "Read your profile and email"),
        ]
        for (index, permission) in permissions.enumerated() {
            let y = 232 + CGFloat(index) * 34
            symbol(permission.0, size: 13, color: Palette.secondary, center: CGPoint(x: DemoPage.innerX + 9, y: y + 9))
            text(permission.1, in: CGRect(x: DemoPage.innerX + 28, y: y, width: DemoPage.innerWidth - 28, height: 18),
                 font: .systemFont(ofSize: 13), color: Palette.ink)
        }

        button(.cancel, title: "Cancel", primary: false)
        button(.authorize, title: "Authorize", primary: true)
        text("You'll be redirected to http://localhost:54213/callback", in: CGRect(x: x, y: 420, width: width, height: 16),
             font: .systemFont(ofSize: 11), color: Palette.tertiary, alignment: .center)
        hint(page.notice ?? "Demo page: choose Authorize, then tap Done below.", y: 456)
    }

    private func drawSignedIn() {
        statusMark(symbol: "checkmark.circle.fill", color: Palette.success)
        title("You're all set", y: 160)
        paragraphText("Claude Code is connected to your \(brand.name) account. You can close this window and go back to your terminal.", y: 198)
        hint(page.notice ?? "Demo: tap Done to tell the agent you're finished.", y: 268)
    }

    private func drawConfirm() {
        logo(at: CGPoint(x: DemoPage.windowSize.width / 2, y: 64))
        title("Allow this device to sign in?", y: 104)
        subtitle("Signed in to \(brand.name) as alex@example.com", y: 138)

        card(CGRect(x: x, y: 180, width: width, height: 148))
        let rows = [("Device", "Codex CLI on MacBook Pro"), ("Location", "Near Berlin, Germany"), ("Requested", "Just now")]
        for (index, row) in rows.enumerated() {
            let y = 200 + CGFloat(index) * 36
            text(row.0, in: CGRect(x: DemoPage.innerX, y: y + 9, width: 90, height: 18),
                 font: .systemFont(ofSize: 13), color: Palette.secondary)
            text(row.1, in: CGRect(x: DemoPage.innerX + 90, y: y + 9, width: DemoPage.innerWidth - 90, height: 18),
                 font: .systemFont(ofSize: 13, weight: .medium), color: Palette.ink, alignment: .right)
            if index > 0 {
                Palette.border.withAlphaComponent(0.6).setFill()
                UIRectFill(CGRect(x: DemoPage.innerX, y: y, width: DemoPage.innerWidth, height: 0.5))
            }
        }

        button(.deny, title: "Deny", primary: false)
        button(.allow, title: "Allow", primary: true)
        hint(page.notice ?? "Demo page: Allow shows the code the agent asked for.", y: 414)
    }

    private func drawCode() {
        logo(at: CGPoint(x: DemoPage.windowSize.width / 2, y: 64))
        title("Your one-time code", y: 104)
        subtitle("Enter it in your terminal to finish signing in.", y: 138)

        guard let codeFrame = page.layout.frames[.code] else { return }
        UIColor.white.setFill()
        let box = UIBezierPath(roundedRect: codeFrame, cornerRadius: 10)
        box.fill()
        (page.hover == .code ? Palette.tertiary : Palette.border).setStroke()
        box.lineWidth = 1
        box.stroke()
        let code = page.code ?? ""
        let font = UIFont.monospacedSystemFont(ofSize: 30, weight: .semibold)
        let codeSize = (code as NSString).size(withAttributes: [.font: font, .kern: 4])
        let codeRect = CGRect(x: codeFrame.midX - codeSize.width / 2, y: codeFrame.midY - codeSize.height / 2,
                              width: codeSize.width, height: codeSize.height)
        if page.codeSelected {
            Palette.selection.setFill()
            UIBezierPath(roundedRect: codeRect.insetBy(dx: -6, dy: -2), cornerRadius: 3).fill()
        }
        text(code, in: codeRect.insetBy(dx: -4, dy: 0), font: font, color: Palette.ink, alignment: .center, kern: 4)

        button(.copyCode, title: page.copied ? "Copied" : "Copy code", primary: true,
               symbol: page.copied ? "checkmark" : "doc.on.doc")
        text("Expires in 10 minutes. Only enter it on a device you trust.", in: CGRect(x: x, y: 322, width: width, height: 16),
             font: .systemFont(ofSize: 11), color: Palette.tertiary, alignment: .center)
        hint(page.notice ?? (page.copied
            ? "Copied on the Mac. Now tap \u{201C}Use copied text\u{201D} below."
            : "Demo: tap Copy code, then \u{201C}Use copied text\u{201D} below."), y: 358)
    }

    private func drawCancelled() {
        statusMark(symbol: "xmark.circle.fill", color: Palette.tertiary)
        title("Sign-in cancelled", y: 160)
        paragraphText("Nothing was shared with the app. You can close this window.", y: 198)
        button(.startOver, title: "Start over", primary: false)
        hint(page.notice ?? "Demo: tap Can't fix to tell the agent, or start over.", y: 322)
    }

    private func drawFooter() {
        let y = DemoPage.footerY
        Palette.border.withAlphaComponent(0.7).setFill()
        UIRectFill(CGRect(x: x, y: y, width: width, height: 0.5))
        for (index, name) in DemoPage.footerLinks.enumerated() {
            guard let frame = page.layout.frames[.footerLink(index)] else { continue }
            let hovered = page.hover == .footerLink(index)
            text(name, in: frame, font: .systemFont(ofSize: 12), color: hovered ? Palette.link : Palette.secondary,
                 alignment: .center, underline: hovered)
        }
        text("\u{00A9} 2026 \(brand.name), Inc.\(DemoCapture.enabled ? "" : " Simulated for the Shedbell demo.")", in: CGRect(x: x, y: y + 50, width: width, height: 16),
             font: .systemFont(ofSize: 11), color: Palette.tertiary, alignment: .center)
    }

    // MARK: - Pieces

    private func logo(at center: CGPoint) {
        tile(center: center, symbol: brand.symbol, color: brand.accent)
    }

    private func tile(center: CGPoint, symbol name: String, color: UIColor) {
        let rect = CGRect(x: center.x - 20, y: center.y - 20, width: 40, height: 40)
        color.setFill()
        UIBezierPath(roundedRect: rect, cornerRadius: 10).fill()
        symbol(name, size: 18, color: .white, center: center)
    }

    private func statusMark(symbol name: String, color: UIColor) {
        symbol(name, size: 52, color: color, center: CGPoint(x: DemoPage.windowSize.width / 2, y: 104))
    }

    private func title(_ string: String, y: CGFloat) {
        text(string, in: CGRect(x: 20, y: y, width: DemoPage.windowSize.width - 40, height: 30),
             font: .systemFont(ofSize: 22, weight: .semibold), color: Palette.ink, alignment: .center)
    }

    private func subtitle(_ string: String, y: CGFloat) {
        text(string, in: CGRect(x: 20, y: y, width: DemoPage.windowSize.width - 40, height: 20),
             font: .systemFont(ofSize: 14), color: Palette.secondary, alignment: .center)
    }

    private func paragraphText(_ string: String, y: CGFloat) {
        text(string, in: CGRect(x: x, y: y, width: width, height: 44),
             font: .systemFont(ofSize: 14), color: Palette.secondary, alignment: .center, wraps: true)
    }

    private func label(_ string: String, y: CGFloat) {
        text(string, in: CGRect(x: DemoPage.innerX, y: y, width: 200, height: 18),
             font: .systemFont(ofSize: 13, weight: .semibold), color: Palette.ink)
    }

    private func card(_ rect: CGRect) {
        let path = UIBezierPath(roundedRect: rect, cornerRadius: 12)
        UIColor.white.setFill()
        path.fill()
        Palette.border.setStroke()
        path.lineWidth = 1
        path.stroke()
    }

    private func hint(_ string: String, y: CGFloat) {
        if DemoCapture.enabled, page.notice == nil { return }
        let rect = CGRect(x: x, y: y, width: width, height: 36)
        Palette.hint.setFill()
        UIBezierPath(roundedRect: rect, cornerRadius: 8).fill()
        symbol("iphone", size: 12, color: Palette.secondary, center: CGPoint(x: rect.minX + 18, y: rect.midY))
        text(string, in: CGRect(x: rect.minX + 32, y: rect.midY - 8, width: rect.width - 44, height: 17),
             font: .systemFont(ofSize: 12, weight: .medium), color: Palette.secondary)
    }

    private func link(_ string: String, element: DemoPage.Element, alignment: NSTextAlignment, size: CGFloat = 12) {
        guard let frame = page.layout.frames[element] else { return }
        let hovered = page.hover == element
        text(string, in: frame.offsetBy(dx: 0, dy: 1), font: .systemFont(ofSize: size, weight: .medium),
             color: Palette.link, alignment: alignment, underline: hovered)
    }

    private func field(_ element: DemoPage.Element, placeholder: String) {
        guard let frame = page.layout.frames[element] else { return }
        let focused = page.focus == element
        let path = UIBezierPath(roundedRect: frame, cornerRadius: 7)
        UIColor.white.setFill()
        path.fill()
        if focused {
            Palette.focus.withAlphaComponent(0.25).setStroke()
            let ring = UIBezierPath(roundedRect: frame.insetBy(dx: -2, dy: -2), cornerRadius: 9)
            ring.lineWidth = 3
            ring.stroke()
        }
        (focused ? Palette.focus : page.hover == element ? Palette.tertiary : Palette.border).setStroke()
        path.lineWidth = focused ? 1.5 : 1
        path.stroke()

        let value = page.text(of: element)
        let secure = element == .passwordField
        let shown = secure ? String(repeating: "\u{2022}", count: value.count) : value
        let font = UIFont.systemFont(ofSize: secure ? 16 : 14)
        let inner = frame.insetBy(dx: 12, dy: 0)
        guard !shown.isEmpty || focused else {
            text(placeholder, in: CGRect(x: inner.minX, y: frame.midY - 9, width: inner.width, height: 18),
                 font: .systemFont(ofSize: 14), color: Palette.tertiary)
            return
        }
        let attributes: [NSAttributedString.Key: Any] = [.font: font, .foregroundColor: Palette.ink]
        let caretIndex = shown.index(shown.startIndex, offsetBy: min(page.caret, shown.count))
        let caretX = focused ? (String(shown[..<caretIndex]) as NSString).size(withAttributes: attributes).width : 0
        let fullWidth = (shown as NSString).size(withAttributes: attributes).width
        // Long text scrolls inside the field to keep the caret visible.
        let shift = max(0, caretX - inner.width + 2)

        context.saveGState()
        context.clip(to: inner.insetBy(dx: -2, dy: 0))
        let lineHeight = font.lineHeight
        let textOrigin = CGPoint(x: inner.minX - shift, y: frame.midY - lineHeight / 2)
        if focused, page.fieldSelected, !shown.isEmpty {
            Palette.selection.setFill()
            UIRectFill(CGRect(x: textOrigin.x, y: frame.midY - 10, width: fullWidth, height: 20))
        }
        (shown as NSString).draw(at: textOrigin, withAttributes: attributes)
        if focused, caretVisible, !page.fieldSelected {
            Palette.ink.setFill()
            UIRectFill(CGRect(x: textOrigin.x + caretX, y: frame.midY - 9, width: 1.5, height: 18))
        }
        context.restoreGState()
    }

    private func button(_ element: DemoPage.Element, title: String, primary: Bool, symbol name: String? = nil) {
        guard let frame = page.layout.frames[element] else { return }
        let hovered = page.hover == element
        let pressed = page.pressed == element && hovered
        let path = UIBezierPath(roundedRect: frame, cornerRadius: 7)
        if primary {
            (hovered ? brand.accentHover : brand.accent).setFill()
            path.fill()
        } else {
            (hovered ? UIColor(white: 0.955, alpha: 1) : .white).setFill()
            path.fill()
            Palette.border.setStroke()
            path.lineWidth = 1
            path.stroke()
        }
        if pressed {
            UIColor.black.withAlphaComponent(0.12).setFill()
            path.fill()
        }
        if page.focus == element {
            Palette.focus.setStroke()
            let ring = UIBezierPath(roundedRect: frame.insetBy(dx: -3, dy: -3), cornerRadius: 10)
            ring.lineWidth = 2
            ring.stroke()
        }
        let color: UIColor = primary ? .white : Palette.ink
        let font = UIFont.systemFont(ofSize: 14, weight: .semibold)
        let titleWidth = (title as NSString).size(withAttributes: [.font: font]).width
        let iconWidth: CGFloat = name == nil ? 0 : 20
        let startX = frame.midX - (titleWidth + iconWidth) / 2
        if let name {
            symbol(name, size: 12, color: color, center: CGPoint(x: startX + 7, y: frame.midY))
        }
        text(title, in: CGRect(x: startX + iconWidth, y: frame.midY - 9, width: titleWidth + 2, height: 18),
             font: font, color: color)
    }

    private func symbol(_ name: String, size: CGFloat, color: UIColor, center: CGPoint) {
        let configuration = UIImage.SymbolConfiguration(pointSize: size, weight: .semibold)
        guard let image = UIImage(systemName: name, withConfiguration: configuration)?
            .withTintColor(color, renderingMode: .alwaysOriginal) else { return }
        let imageSize = image.size
        image.draw(in: CGRect(x: center.x - imageSize.width / 2, y: center.y - imageSize.height / 2,
                              width: imageSize.width, height: imageSize.height))
    }

    private func text(
        _ string: String, in rect: CGRect, font: UIFont, color: UIColor, alignment: NSTextAlignment = .left,
        kern: CGFloat = 0, underline: Bool = false, wraps: Bool = false
    ) {
        var attributes: [NSAttributedString.Key: Any] = [
            .font: font, .foregroundColor: color, .paragraphStyle: paragraph(alignment, truncating: !wraps),
        ]
        if kern != 0 { attributes[.kern] = kern }
        if underline { attributes[.underlineStyle] = NSUnderlineStyle.single.rawValue }
        NSAttributedString(string: string, attributes: attributes)
            .draw(with: rect, options: [.usesLineFragmentOrigin, .truncatesLastVisibleLine], context: nil)
    }

    private func paragraph(_ alignment: NSTextAlignment, truncating: Bool) -> NSParagraphStyle {
        let style = NSMutableParagraphStyle()
        style.alignment = alignment
        style.lineBreakMode = truncating ? .byTruncatingTail : .byWordWrapping
        style.lineSpacing = truncating ? 0 : 3
        return style
    }
}
