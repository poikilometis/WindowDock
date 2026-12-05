import AppKit
import CoreGraphics

private struct SmokeError: LocalizedError {
    let reason: String
    var errorDescription: String? { reason }
}

private struct DesktopUnavailable: Error {}

@main
@MainActor
struct PackageSmoke {
    static func main() async {
        do {
            try await run()
        } catch is DesktopUnavailable {
            print("A logged-in WindowServer session with an active display is required for the desktop smoke test.")
            exit(77)
        } catch {
            FileHandle.standardError.write(Data("WindowDock desktop smoke: \(error.localizedDescription)\n".utf8))
            exit(EXIT_FAILURE)
        }
    }

    private static func run() async throws {
        let arguments = CommandLine.arguments
        guard arguments.count == 2 else {
            throw SmokeError(reason: "Pass the path to the freshly extracted WindowDock.app.")
        }
        let bundle = URL(fileURLWithPath: arguments[1], isDirectory: true).resolvingSymlinksInPath()
        let identifier = "io.github.poikilometis.WindowDock"
        guard Bundle(url: bundle)?.bundleIdentifier == identifier else {
            throw SmokeError(reason: "The supplied bundle does not identify WindowDock.")
        }
        guard NSRunningApplication.runningApplications(withBundleIdentifier: identifier).isEmpty else {
            throw SmokeError(reason: "Close all existing WindowDock instances before the smoke test.")
        }
        guard try onScreenWindows() != nil, CGMainDisplayID() != kCGNullDirectDisplay else {
            throw DesktopUnavailable()
        }

        let files = FileManager.default
        let profile = files.temporaryDirectory.appendingPathComponent("windowdock-smoke-\(UUID())", isDirectory: true)
        try files.createDirectory(at: profile, withIntermediateDirectories: false, attributes: [.posixPermissions: 0o700])
        defer { try? files.removeItem(at: profile) }

        let config = NSWorkspace.OpenConfiguration()
        config.arguments = ["--data-dir", profile.path, "--language", "en"]
        config.activates = false
        config.addsToRecentItems = false
        config.allowsRunningApplicationSubstitution = false
        config.createsNewApplicationInstance = true
        config.promptsUserIfNeeded = false

        let application: NSRunningApplication = try await withCheckedThrowingContinuation { continuation in
            NSWorkspace.shared.openApplication(at: bundle, configuration: config) { app, error in
                if let app {
                    continuation.resume(returning: app)
                } else {
                    continuation.resume(throwing: error ?? SmokeError(reason: "Launch Services returned no application."))
                }
            }
        }
        let pid = application.processIdentifier
        guard pid > 0, application.bundleURL?.resolvingSymlinksInPath().path == bundle.path else {
            throw SmokeError(reason: "Launch Services returned a different application instance.")
        }
        defer {
            if !application.isTerminated {
                _ = application.forceTerminate()
            }
        }

        let clock = ContinuousClock()
        let deadline = clock.now + .seconds(20)
        var windowWasVisible = false
        while clock.now < deadline, !application.isTerminated {
            guard let windows = try onScreenWindows() else {
                throw SmokeError(reason: "The WindowServer session disappeared after launch.")
            }
            let visible = windows.contains(where: { isMainWindow($0, of: pid) })
            if visible && windowWasVisible {
                print("WindowServer reported the packaged WindowDock window for PID \(pid).")
                return
            }
            windowWasVisible = visible
            try await clock.sleep(for: .milliseconds(200))
        }
        throw SmokeError(reason: application.isTerminated
            ? "WindowDock exited before presenting its window."
            : "WindowDock did not present a normal on-screen window within 20 seconds.")
    }

    private static func onScreenWindows() throws -> [[String: Any]]? {
        guard let snapshot = CGWindowListCopyWindowInfo(
            [.optionOnScreenOnly, .excludeDesktopElements], kCGNullWindowID
        ) else { return nil }
        guard let windows = snapshot as? [[String: Any]] else {
            throw SmokeError(reason: "WindowServer returned unexpected window metadata.")
        }
        return windows
    }

    private static func isMainWindow(_ window: [String: Any], of pid: pid_t) -> Bool {
        guard window[kCGWindowOwnerPID as String] as? Int32 == pid,
            window[kCGWindowLayer as String] as? Int == 0,
            let dictionary = window[kCGWindowBounds as String] as? NSDictionary,
            let bounds = CGRect(dictionaryRepresentation: dictionary as CFDictionary)
        else { return false }
        return bounds.width >= 320 && bounds.height >= 240
    }
}
