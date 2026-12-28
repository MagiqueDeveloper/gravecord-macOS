import AppKit

/// The app waits for "visible" before unpacking. It quits only after the
/// helper checks the prepared replacement and returns "accepted".
final class Installer {
    private let update: Update
    private let splash = Splash()
    private let parent = getppid()
    private var accepted = false
    private var child: Process?
    private var relaunch = Relaunch()
    private var swapped = false
    private var launched = false
    private var legacy = false
    private var showingError = false
    private var since = ProcessInfo.processInfo.systemUptime

    init(_ update: Update) throws {
        self.update = update
        try update.check(update.installed, target: false)
        guard splash.window?.isVisible == true else { throw CocoaError(.executableLoad) }
        try update.signal("visible")
    }

    private func finish(clean: Bool) -> Never {
        if clean { try? FileManager.default.removeItem(at: update.folder) }
        exit(0)
    }

    func tick() {
        guard !showingError else { return }
        if !NSWorkspace.shared.accessibilityDisplayShouldReduceMotion { splash.needsDisplay = true }
        if let process = child {
            let running = process.isRunning
            let failed = !running && Relaunch.crashed(process.terminationReason, process.terminationStatus)
            let pid = process.processIdentifier
            let drawn = update.drawn(pid) || (legacy && running && legacyWindowVisible(pid))
            switch relaunch.observe(drawn: drawn, running: running, failed: failed) {
            case .complete: finish(clean: true)
            case .stopped: finish(clean: false)
            case .wait:
                if ProcessInfo.processInfo.systemUptime - since > 20 {
                    splash.show(3, "Still opening Gravecord…")
                }
            case .retry: child = nil
            case .recover: recover("Gravecord exited before opening its window (status \(process.terminationStatus)).")
            }
            return
        }
        if swapped {
            launch()
            return
        }
        if !accepted {
            guard parent > 1, update.received("visible") else { exit(1) }
            guard getppid() == parent else { finish(clean: true) }
            guard update.received("prepared") else { return }
            do {
                try update.check(update.replacement, target: true)
                legacy = !FileManager.default.fileExists(
                    atPath: update.replacement.appendingPathComponent("Contents/Helpers/gravecord-updater").path)
                try update.signal("accepted")
                accepted = true
                splash.show(2, "Installing update…")
            } catch { exit(1) }
            return
        }
        guard update.received("accepted") else { exit(1) }
        guard getppid() != parent else { return }
        guard update.received("commit") else { finish(clean: true) }
        do {
            try update.exchange()
            swapped = true
        } catch {
            recover("The application could not be replaced. " + error.localizedDescription)
        }
    }

    // Switching from a new nightly back to 0.7.0 can install an older build
    // without the first-frame callback. Only accept that child's main window.
    private func legacyWindowVisible(_ pid: pid_t) -> Bool {
        let windows = CGWindowListCopyWindowInfo([.optionOnScreenOnly, .excludeDesktopElements], kCGNullWindowID)
        return (windows as? [[String: Any]])?.contains { window in
            guard window[kCGWindowOwnerPID as String] as? pid_t == pid,
                  window[kCGWindowLayer as String] as? Int == 0,
                  let bounds = window[kCGWindowBounds as String] as? [String: CGFloat],
                  let width = bounds["Width"], let height = bounds["Height"] else { return false }
            return width >= 400 && height >= 300
        } == true
    }

    private func launch() {
        splash.show(3, relaunch.retried ? "Trying again…" : "Reopening Gravecord…")
        let process = Process()
        process.executableURL = update.executable
        process.currentDirectoryURL = update.installed.deletingLastPathComponent()
        var env = ProcessInfo.processInfo.environment
        env["GRAVECORD_UPDATE_ID"] = update.id
        process.environment = env
        do {
            try process.run()
            launched = true
            child = process
            since = ProcessInfo.processInfo.systemUptime
        } catch {
            if !launched && swapped {
                do {
                    try update.exchange()
                    swapped = false
                    try update.check(update.installed, target: false)
                } catch {
                    recover("Could not verify the previous app. " + error.localizedDescription, canOpen: false)
                    return
                }
            }
            recover(error.localizedDescription)
        }
    }

    private func recover(_ problem: String, canOpen: Bool = true) {
        showingError = true
        splash.hide()
        let alert = NSAlert()
        alert.alertStyle = .warning
        alert.messageText = swapped ? "Gravecord couldn’t open" : "Update couldn’t be installed"
        alert.informativeText = canOpen
            ? (swapped ? "The previous version is saved on your Mac." : "The previous version is still installed.")
            : "Gravecord couldn’t confirm the previous version was restored. See details for its location."
        if canOpen { alert.addButton(withTitle: "Open Again") }
        let details = alert.addButton(withTitle: "Show Details")
        alert.addButton(withTitle: "Close")
        NSApp.activate(ignoringOtherApps: true)
        while true {
            let response = alert.runModal()
            let index = response.rawValue - NSApplication.ModalResponse.alertFirstButtonReturn.rawValue
            if canOpen && index == 0 {
                if !swapped {
                    NSWorkspace.shared.open(update.installed)
                    finish(clean: true)
                }
                child = nil
                splash.reveal()
                showingError = false
                return
            }
            if index == alert.buttons.firstIndex(of: details) {
                alert.informativeText = problem + "\n\nPrevious app: " + (swapped ? update.replacement : update.installed).path
                details.isEnabled = false
                continue
            }
            finish(clean: !swapped && canOpen)
        }
    }
}

guard CommandLine.arguments.count == 3,
      let update = Update(helper: URL(fileURLWithPath: CommandLine.arguments[0]).resolvingSymlinksInPath(),
                          name: CommandLine.arguments[1], version: CommandLine.arguments[2]) else { exit(2) }
let app = NSApplication.shared
app.setActivationPolicy(.accessory)
app.finishLaunching()
guard let installer = try? Installer(update) else { exit(1) }
Timer.scheduledTimer(withTimeInterval: 1.0 / 30, repeats: true) { _ in installer.tick() }
app.run()
