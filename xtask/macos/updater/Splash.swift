import AppKit

/// A standalone, nonactivating window. Its mark uses the same outline and
/// blink cadence as dc_release::update_mark, in the Mac app icon's colors.
final class Splash: NSView {
    private let title = NSTextField(labelWithString: "")
    private let detail = NSTextField(labelWithString: "")
    private let started = ProcessInfo.processInfo.systemUptime
    private var step = 1
    private var status = ""
    private let purple = NSColor(srgbRed: 88/255, green: 101/255, blue: 242/255, alpha: 1)
    private let panel = NSPanel(contentRect: NSRect(x: 0, y: 0, width: 352, height: 132),
                                styleMask: [.borderless, .nonactivatingPanel],
                                backing: .buffered, defer: false)

    init() {
        super.init(frame: panel.frame)
        title.font = .systemFont(ofSize: 15, weight: .semibold)
        title.frame = NSRect(x: 126, y: 73, width: 213, height: 23)
        detail.font = .systemFont(ofSize: 13)
        detail.textColor = .secondaryLabelColor
        detail.frame = NSRect(x: 126, y: 51, width: 200, height: 20)
        addSubview(title)
        addSubview(detail)
        panel.title = "Gravecord Update"
        panel.isOpaque = false
        panel.backgroundColor = .clear
        panel.hasShadow = true
        panel.hidesOnDeactivate = false
        panel.isMovableByWindowBackground = true
        panel.level = .floating
        panel.contentView = self
        panel.center()
        show(1, "Preparing update…")
        panel.orderFrontRegardless()
        panel.displayIfNeeded()
    }

    required init?(coder: NSCoder) { fatalError() }

    func show(_ step: Int, _ message: String) {
        guard status != message else { return }
        self.step = step
        status = message
        title.stringValue = message
        detail.stringValue = "Step \(step) of 3"
        needsDisplay = true
    }

    func hide() { panel.orderOut(nil) }
    func reveal() { panel.orderFrontRegardless() }

    override func draw(_ dirtyRect: NSRect) {
        let dark = effectiveAppearance.bestMatch(from: [.darkAqua, .aqua]) == .darkAqua
        let time = ProcessInfo.processInfo.systemUptime - started
        let reduce = NSWorkspace.shared.accessibilityDisplayShouldReduceMotion
        let card = NSBezierPath(roundedRect: bounds.insetBy(dx: 0.5, dy: 0.5), xRadius: 21, yRadius: 21)
        NSColor.windowBackgroundColor.setFill()
        card.fill()
        NSColor.separatorColor.setStroke()
        card.stroke()
        for index in 1...3 {
            let tint = dark ? NSColor(srgbRed: 0.54, green: 0.58, blue: 1, alpha: 1) : purple
            let alpha = index == step && !reduce ? 0.8 + 0.2 * cos(time * 3.7) : 1
            (index > step ? NSColor.separatorColor : tint.withAlphaComponent(alpha)).setFill()
            let x = 126 + (index - 1) * 68
            NSBezierPath(roundedRect: NSRect(x: x, y: 36, width: 63, height: 4), xRadius: 2, yRadius: 2).fill()
        }
        purple.setFill()
        NSBezierPath(roundedRect: NSRect(x: 28, y: 28, width: 76, height: 76), xRadius: 18, yRadius: 18).fill()
        func point(_ x: CGFloat, _ y: CGFloat) -> NSPoint { NSPoint(x: 66 + (x - 8) * 4.6, y: 66 - (y - 8) * 4.6) }
        let mark = NSBezierPath()
        mark.move(to: point(3, 13))
        mark.line(to: point(3.85, 7))
        mark.curve(to: point(7.9, 3), controlPoint1: point(4.2, 4.4), controlPoint2: point(5.6, 3))
        mark.line(to: point(8.9, 3))
        mark.curve(to: point(12.65, 7.6), controlPoint1: point(11.6, 3), controlPoint2: point(13.04, 4.8))
        mark.line(to: point(11.9, 13))
        mark.close()
        NSColor.white.setFill()
        mark.fill()
        purple.setFill()
        let look = reduce || step == 3 ? 0 : min(1, max(-1, sin(time * 1.7) * 1.7)) * 0.6
        let blink = time.truncatingRemainder(dividingBy: 3.4)
        let open = reduce ? 1 : max(0.18, min(1, abs(blink - 3.32) / 0.08))
        NSRect(origin: point(6 + look, 8 + open), size: NSSize(width: 4.6, height: 9.2 * open)).fill()
        NSRect(origin: point(9 + look, 8), size: NSSize(width: 9.2, height: 4.6 * open)).fill()
    }
}
