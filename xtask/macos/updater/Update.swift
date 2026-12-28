import Foundation
import Darwin

/// The parent prepares the replacement beside the installation. Exchanging both
/// directories in one operation leaves the app in place even if the swap fails.
struct Update {
    let folder: URL
    let installed: URL
    let version: String
    let id: String
    var replacement: URL { folder.appendingPathComponent("extract/gravecord.app") }
    var executable: URL { installed.appendingPathComponent("Contents/MacOS/gravecord") }

    init?(helper: URL, name: String, version: String) {
        let folder = helper.deletingLastPathComponent()
        let prefix = ".gravecord-update-"
        let id = String(folder.lastPathComponent.dropFirst(prefix.count))
        guard folder.lastPathComponent.hasPrefix(prefix), UUID(uuidString: id) != nil,
              name.hasSuffix(".app"), !name.contains("/"), !version.isEmpty else { return nil }
        self.id = id
        self.folder = folder
        self.installed = folder.deletingLastPathComponent().appendingPathComponent(name)
        self.version = version
    }

    func signal(_ name: String) throws {
        try Data().write(to: folder.appendingPathComponent(name), options: .withoutOverwriting)
    }

    func received(_ name: String) -> Bool {
        FileManager.default.fileExists(atPath: folder.appendingPathComponent(name).path)
    }

    func drawn(_ pid: Int32) -> Bool {
        let note = folder.appendingPathComponent("drawn-\(pid)")
        return (try? String(contentsOf: note, encoding: .utf8)) == version
    }

    func check(_ app: URL, target: Bool) throws {
        let info = app.appendingPathComponent("Contents/Info.plist")
        let data = try Data(contentsOf: info)
        guard let plist = try PropertyListSerialization.propertyList(from: data, format: nil) as? [String: Any],
              plist["CFBundleIdentifier"] as? String == "com.gravecord.app",
              !target || plist["CFBundleShortVersionString"] as? String == version,
              app.resolvingSymlinksInPath().path == app.path,
              FileManager.default.isExecutableFile(atPath: app.appendingPathComponent("Contents/MacOS/gravecord").path)
        else { throw CocoaError(.fileReadCorruptFile) }
    }

    func exchange() throws {
        guard renamex_np(installed.path, replacement.path, UInt32(RENAME_SWAP)) == 0 else {
            throw POSIXError(POSIXErrorCode(rawValue: errno) ?? .EIO)
        }
    }
}

/// The tracked child is Gravecord itself. A normal exit (including a
/// single-instance redirect) and a long launch must never trigger a retry.
struct Relaunch {
    enum Action: Equatable { case wait, complete, stopped, retry, recover }
    private(set) var retried = false

    static func crashed(_ reason: Process.TerminationReason, _ status: Int32) -> Bool {
        if reason == .exit { return status != 0 }
        // A user or the system explicitly stopping the app is not a crash.
        return ![SIGTERM, SIGINT, SIGKILL, SIGHUP].contains(status)
    }

    mutating func observe(drawn: Bool, running: Bool, failed: Bool) -> Action {
        if drawn { return .complete }
        if running { return .wait }
        if !failed { return .stopped }
        if retried { return .recover }
        retried = true
        return .retry
    }
}
