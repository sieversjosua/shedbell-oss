import QuartzCore

@MainActor
protocol DisplayLinkTarget: AnyObject {
    func displayLinkFired(_ link: CADisplayLink)
}

/// CADisplayLink retains its target; this proxy holds the real target weakly.
final class DisplayLinkProxy: NSObject {
    private weak var target: DisplayLinkTarget?

    private init(target: DisplayLinkTarget) {
        self.target = target
    }

    /// A display link on the main run loop at up to 120 Hz (ProMotion).
    @MainActor
    static func makeLink(for target: DisplayLinkTarget) -> CADisplayLink {
        let proxy = DisplayLinkProxy(target: target)
        let link = CADisplayLink(target: proxy, selector: #selector(fire(_:)))
        link.preferredFrameRateRange = CAFrameRateRange(minimum: 60, maximum: 120, preferred: 120)
        link.add(to: .main, forMode: .common)
        return link
    }

    @objc private func fire(_ link: CADisplayLink) {
        MainActor.assumeIsolated { target?.displayLinkFired(link) }
    }
}
