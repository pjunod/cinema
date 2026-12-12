import AppKit

private enum InstallError: LocalizedError {
    case missingPayload
    case commandFailed(String, Int32)

    var errorDescription: String? {
        switch self {
        case .missingPayload: return "The installer payload is missing. Download the disk image again."
        case let .commandFailed(tool, status): return "\(tool) exited with status \(status)."
        }
    }
}

@main
final class Installer: NSObject, NSApplicationDelegate {
    private var installing = false

    static func main() {
        let application = NSApplication.shared
        let installer = Installer()
        application.setActivationPolicy(.regular)
        application.delegate = installer
        application.run()
    }

    func applicationDidFinishLaunching(_ notification: Notification) {
        NSApp.activate(ignoringOtherApps: true)
        let prompt = NSAlert()
        prompt.messageText = "Install Cinema"
        prompt.informativeText = "Install or update the Cinema server and its menu bar app for your Mac account."
        prompt.addButton(withTitle: "Install")
        prompt.addButton(withTitle: "Cancel")
        if prompt.runModal() == .alertFirstButtonReturn {
            install()
        } else {
            NSApp.terminate(nil)
        }
    }

    func applicationShouldTerminate(_ sender: NSApplication) -> NSApplication.TerminateReply {
        installing ? .terminateCancel : .terminateNow
    }

    private func install() {
        let progress = NSAlert()
        progress.messageText = "Installing Cinema"
        progress.informativeText = "Cinema is preparing the installation. If the server is running, Cinema will wait for active work to finish."
        let spinner = NSProgressIndicator(frame: NSRect(x: 0, y: 0, width: 280, height: 18))
        spinner.style = .bar
        spinner.isIndeterminate = true
        progress.accessoryView = spinner
        progress.addButton(withTitle: "Installing…").isEnabled = false
        progress.window.standardWindowButton(.closeButton)?.isEnabled = false
        spinner.startAnimation(nil)
        installing = true
        DispatchQueue.global(qos: .userInitiated).async {
            let outcome = Self.runInstaller()
            DispatchQueue.main.async {
                NSApp.stopModal()
                DispatchQueue.main.async { self.showResult(outcome) }
            }
        }
        progress.runModal()
        progress.window.orderOut(nil)
    }

    private func showResult(_ result: (error: String?, log: String)) {
        installing = false
        let summary = NSAlert()
        if let error = result.error {
            summary.alertStyle = .critical
            summary.messageText = "Cinema could not finish installing"
            summary.informativeText = error
        } else {
            summary.messageText = "Cinema is installed"
            summary.informativeText = "Open Plurx Server from your Applications folder or find its icon in the menu bar."
        }
        if result.error != nil, !result.log.isEmpty {
            let scroll = NSScrollView(frame: NSRect(x: 0, y: 0, width: 420, height: 140))
            let output = NSTextView(frame: scroll.bounds)
            output.string = result.log
            output.font = .monospacedSystemFont(ofSize: 11, weight: .regular)
            output.isEditable = false
            output.isVerticallyResizable = true
            output.autoresizingMask = [.width]
            scroll.documentView = output
            scroll.hasVerticalScroller = true
            summary.accessoryView = scroll
        }
        summary.addButton(withTitle: "Done")
        summary.runModal()
        NSApp.terminate(nil)
    }

    private static func runInstaller() -> (error: String?, log: String) {
        let files = FileManager.default
        let staging = files.temporaryDirectory.appendingPathComponent("cinema-install-\(UUID().uuidString)")
        do {
            try files.createDirectory(at: staging, withIntermediateDirectories: false,
                                      attributes: [.posixPermissions: 0o700])
        } catch {
            return (error.localizedDescription, "")
        }
        defer { try? files.removeItem(at: staging) }
        let log = staging.appendingPathComponent("install.log")
        do {
            guard let archive = Bundle.main.url(forResource: "server", withExtension: "tar.gz") else {
                throw InstallError.missingPayload
            }
            let package = staging.appendingPathComponent("package")
            try files.createDirectory(at: package, withIntermediateDirectories: false)
            try Data().write(to: log)
            let output = try FileHandle(forWritingTo: log)
            defer { try? output.close() }
            try run("/usr/bin/codesign", ["--verify", "--strict", Bundle.main.bundlePath], output)
            try run("/usr/bin/tar", ["-xzf", archive.path, "-C", package.path, "--strip-components", "1"], output)
            try run("/bin/bash", [package.appendingPathComponent("install").path], output)
            return (nil, "")
        } catch {
            let details = (try? readLogTail(log)) ?? ""
            return (controllerError(in: details) ?? error.localizedDescription, details)
        }
    }

    private static func controllerError(in output: String) -> String? {
        for line in output.split(whereSeparator: \.isNewline).reversed() {
            guard let response = try? JSONSerialization.jsonObject(with: Data(line.utf8)) as? [String: Any],
                  let error = response["error"] as? [String: Any],
                  let message = error["message"] as? String, !message.isEmpty else { continue }
            return message
        }
        return nil
    }

    private static func readLogTail(_ log: URL) throws -> String {
        let reader = try FileHandle(forReadingFrom: log)
        defer { try? reader.close() }
        let end = try reader.seekToEnd()
        let limit: UInt64 = 32 * 1024
        try reader.seek(toOffset: end > limit ? end - limit : 0)
        return String(decoding: try reader.read(upToCount: Int(limit)) ?? Data(), as: UTF8.self)
    }

    private static func run(_ executable: String, _ arguments: [String], _ output: FileHandle) throws {
        let process = Process()
        process.executableURL = URL(fileURLWithPath: executable)
        process.arguments = arguments
        process.environment = ["PATH": "/usr/bin:/bin:/usr/sbin:/sbin", "HOME": NSHomeDirectory()]
        process.currentDirectoryURL = URL(fileURLWithPath: NSHomeDirectory())
        process.standardInput = FileHandle.nullDevice
        process.standardOutput = output
        process.standardError = output
        try process.run()
        process.waitUntilExit()
        guard process.terminationReason == .exit, process.terminationStatus == 0 else {
            throw InstallError.commandFailed(URL(fileURLWithPath: executable).lastPathComponent, process.terminationStatus)
        }
    }
}
