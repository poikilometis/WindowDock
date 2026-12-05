import AppKit
import CoreGraphics

struct SmokeError: LocalizedError {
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
        } catch let unavailable as VoiceOverUnavailable {
            print(unavailable.reason)
            exit(77)
        } catch {
            FileHandle.standardError.write(Data("WindowDock desktop smoke: \(error.localizedDescription)\n".utf8))
            exit(EXIT_FAILURE)
        }
    }

    private static func run() async throws {
        let arguments = CommandLine.arguments
        let testAccessibility = arguments.count == 4 && arguments[2] == "--workspace-accessibility"
        let testVoiceOver = arguments.count == 4 && arguments[2] == "--voiceover"
        guard arguments.count == 2 || testAccessibility || testVoiceOver else {
            throw SmokeError(reason: "Pass WindowDock.app and optionally --workspace-accessibility or --voiceover with CATALOG_DIRECTORY.")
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
        if testVoiceOver {
            try HostedVoiceOver.requireHostedAccess()
            let catalogs = try WorkspaceAccessibility.catalogs(at: URL(fileURLWithPath: arguments[3]))
            guard let english = catalogs.first(where: { $0.language == "en" }) else {
                throw SmokeError(reason: "The VoiceOver probe requires the English localization catalog.")
            }
            try await smoke(bundle, language: "en", activate: true) { application in
                try await HostedVoiceOver.verify(english, application: application)
            }
        } else if testAccessibility {
            guard WorkspaceAccessibility.isTrusted else {
                print("The macOS workspace Accessibility check requires an existing Accessibility grant.")
                exit(77)
            }
            let catalogs = try WorkspaceAccessibility.catalogs(at: URL(fileURLWithPath: arguments[3]))
            let canPost = WorkspaceAccessibility.canPostKeyboard
            if !canPost {
                print("This runner lacks keyboard event posting permission. Checking workspace control names only.")
            }
            for catalog in catalogs {
                try await smoke(bundle, language: catalog.language, activate: canPost) { application in
                    try await WorkspaceAccessibility.verify(catalog, application: application, keyboard: canPost)
                }
            }
        } else {
            try await smoke(bundle, language: "en")
        }
    }

    private static func smoke(
        _ bundle: URL,
        language: String,
        activate: Bool = false,
        verify: (@MainActor (NSRunningApplication) async throws -> Void)? = nil
    ) async throws {
        let files = FileManager.default
        let profile = files.temporaryDirectory.appendingPathComponent("windowdock-smoke-\(UUID())", isDirectory: true)
        try files.createDirectory(at: profile, withIntermediateDirectories: false, attributes: [.posixPermissions: 0o700])
        defer { try? files.removeItem(at: profile) }

        let config = NSWorkspace.OpenConfiguration()
        config.arguments = ["--data-dir", profile.path, "--language", language]
        config.activates = activate
        config.addsToRecentItems = false
        config.allowsRunningApplicationSubstitution = false
        config.createsNewApplicationInstance = true
        config.promptsUserIfNeeded = false

        let application = try await NSWorkspace.shared.openApplication(at: bundle, configuration: config)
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
                try await verify?(application)
                _ = application.forceTerminate()
                let exitDeadline = clock.now + .seconds(3)
                while !application.isTerminated && clock.now < exitDeadline {
                    try await clock.sleep(for: .milliseconds(50))
                }
                guard application.isTerminated else {
                    throw SmokeError(reason: "The launched WindowDock instance did not exit.")
                }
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
