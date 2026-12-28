// Run with Update.swift only. No windows, network requests or real apps.
import Foundation

var launch = Relaunch()
precondition(!Relaunch.crashed(.exit, 0))
precondition(!Relaunch.crashed(.uncaughtSignal, SIGTERM))
precondition(!Relaunch.crashed(.uncaughtSignal, SIGKILL))
precondition(Relaunch.crashed(.uncaughtSignal, SIGABRT))
precondition(Relaunch.crashed(.exit, 1))
precondition(launch.observe(drawn: false, running: true, failed: false) == .wait)
precondition(launch.observe(drawn: false, running: false, failed: false) == .stopped)
precondition(!launch.retried)
precondition(launch.observe(drawn: false, running: false, failed: true) == .retry)
precondition(launch.observe(drawn: false, running: true, failed: false) == .wait)
precondition(launch.observe(drawn: false, running: false, failed: true) == .recover)
precondition(launch.observe(drawn: true, running: false, failed: true) == .complete)
precondition(launch.observe(drawn: true, running: true, failed: false) == .complete)

let files = FileManager.default
let root = files.temporaryDirectory.resolvingSymlinksInPath().appendingPathComponent(UUID().uuidString)
let folder = root.appendingPathComponent(".gravecord-update-" + UUID().uuidString)
let helper = folder.appendingPathComponent("gravecord-updater")
try files.createDirectory(at: folder, withIntermediateDirectories: true)
defer { try? files.removeItem(at: root) }
let update = Update(helper: helper, name: "A Mac's Gravecord.app", version: "0.7.1")!
precondition(Update(helper: helper, name: "../elsewhere.app", version: "0.7.1") == nil)
precondition(Update(helper: root, name: "other.app", version: "0.7.1") == nil)

func makeBundle(_ path: URL, _ version: String) throws {
    let contents = path.appendingPathComponent("Contents")
    try files.createDirectory(at: contents.appendingPathComponent("MacOS"), withIntermediateDirectories: true)
    let info = ["CFBundleIdentifier": "com.gravecord.app", "CFBundleShortVersionString": version]
    try PropertyListSerialization.data(fromPropertyList: info, format: .xml, options: 0)
        .write(to: contents.appendingPathComponent("Info.plist"))
    let binary = contents.appendingPathComponent("MacOS/gravecord")
    try Data(version.utf8).write(to: binary)
    try files.setAttributes([.posixPermissions: 0o755], ofItemAtPath: binary.path)
}
try makeBundle(update.installed, "0.7.0")
do { try update.exchange(); fatalError("swap without a replacement succeeded") } catch {}
try update.check(update.installed, target: false)
do { try update.check(update.installed, target: true); fatalError("stale version accepted") } catch {}
try makeBundle(update.replacement, "0.7.1")
try update.check(update.replacement, target: true)
try update.exchange()
try update.check(update.installed, target: true)
try update.exchange()
let restored = try String(contentsOf: update.executable, encoding: .utf8)
precondition(restored == "0.7.0")
try update.signal("visible")
precondition(update.received("visible"))
let marker = folder.appendingPathComponent("drawn-123")
try Data("0.7.0".utf8).write(to: marker)
precondition(!update.drawn(123))
try Data("0.7.1".utf8).write(to: marker)
precondition(!update.drawn(124))
precondition(update.drawn(123))
print("Mac updater swap, restore, first window and retry checks passed")
