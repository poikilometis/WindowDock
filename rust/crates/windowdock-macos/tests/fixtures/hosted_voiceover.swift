import AppKit
import ApplicationServices
import Carbon.HIToolbox

struct VoiceOverUnavailable: Error {
    let reason: String
}

@MainActor
enum HostedVoiceOver {
    private static let spokenControls = [
        "WorkspaceSession.NewTab",
        "MainWindowCommands.FindWindow",
        "ProfileReset.Diagnostics",
    ]
    private static let voiceOverModifiers: CGEventFlags = [.maskControl, .maskAlternate]

    static func requireHostedAccess() throws {
        let env = ProcessInfo.processInfo.environment
        guard env["GITHUB_ACTIONS"] == "true", env["RUNNER_ENVIRONMENT"] == "github-hosted" else {
            throw SmokeError(reason: "Run the VoiceOver probe in its dedicated GitHub-hosted desktop job.")
        }
        guard WorkspaceAccessibility.isTrusted else {
            throw VoiceOverUnavailable(reason: "VoiceOver verification requires an existing Accessibility grant.")
        }
        guard WorkspaceAccessibility.canPostKeyboard else {
            throw VoiceOverUnavailable(reason: "VoiceOver verification requires an existing keyboard event posting grant.")
        }
    }

    static func verify(_ catalog: WorkspaceAccessibility.Catalog, application: NSRunningApplication) async throws {
        let expected = try Set(spokenControls.map { key in
            guard let title = catalog.labels[key], !title.isEmpty else {
                throw SmokeError(reason: "Missing VoiceOver fixture label \(key).")
            }
            return title
        })
        guard try await waitUntil(seconds: 6, { isFrontmost(application) }) else {
            throw SmokeError(reason: "The fixture did not become active before the VoiceOver check.")
        }

        let workspace = NSWorkspace.shared
        let alreadyEnabled = workspace.isVoiceOverEnabled
        let pasteboard = NSPasteboard.general
        let firstChange = pasteboard.changeCount
        defer {
            if pasteboard.changeCount != firstChange { pasteboard.clearContents() }
        }

        var launchedVoiceOver: NSRunningApplication?
        let outcome: Result<Void, Error>
        do {
            if !alreadyEnabled {
                try postKey(kVK_F5, flags: .maskCommand)
                let ready = try await waitForStartup(application)
                if !ready {
                    guard !workspace.isVoiceOverEnabled else {
                        throw VoiceOverUnavailable(reason: "VoiceOver started, but the hosted session did not return focus to WindowDock.")
                    }
                    print("Command-F5 left VoiceOver disabled. Opening the installed VoiceOver application through Launch Services.")
                    launchedVoiceOver = try await launchVoiceOver()
                    guard try await waitForStartup(application) else {
                        throw VoiceOverUnavailable(reason: "The hosted WindowServer did not start a usable VoiceOver session after Command-F5 or Launch Services.")
                    }
                }
            }
            print("AppKit reports VoiceOver running. Checking spoken output for the WindowDock fixture.")
            var spoken = Set<String>()
            try await WorkspaceAccessibility.verify(catalog, application: application, keyboard: true) { title in
                if expected.contains(title) {
                    try await verifyPhrase(for: title, application: application, pasteboard: pasteboard)
                    spoken.insert(title)
                }
            }
            guard spoken == expected else {
                throw SmokeError(reason: "VoiceOver verification missed \(expected.subtracting(spoken).sorted()).")
            }
            outcome = .success(())
        } catch {
            outcome = .failure(error)
        }

        if !alreadyEnabled {
            if workspace.isVoiceOverEnabled {
                try postKey(kVK_F5, flags: .maskCommand)
                let stopped = try await waitUntil(seconds: 2, { !workspace.isVoiceOverEnabled })
                if !stopped, let launchedVoiceOver, !launchedVoiceOver.isTerminated {
                    _ = launchedVoiceOver.forceTerminate()
                }
                guard try await waitUntil(seconds: 6, { !workspace.isVoiceOverEnabled }) else {
                    throw SmokeError(reason: "The VoiceOver session started by this test did not stop.")
                }
                print("Stopped the VoiceOver session started by this test.")
            } else if let welcome = welcomeProcess() {
                try postKey(kVK_Escape, pid: welcome)
            } else if let launchedVoiceOver, !launchedVoiceOver.isTerminated {
                _ = launchedVoiceOver.forceTerminate()
            }
        }
        try outcome.get()
    }

    private static func launchVoiceOver() async throws -> NSRunningApplication? {
        let bundle = URL(fileURLWithPath: "/System/Library/CoreServices/VoiceOver.app", isDirectory: true)
        let identifier = "com.apple.VoiceOver"
        guard Bundle(url: bundle)?.bundleIdentifier == identifier else {
            throw VoiceOverUnavailable(reason: "Launch Services fallback could not identify the installed Apple VoiceOver app.")
        }
        let existing = NSRunningApplication.runningApplications(withBundleIdentifier: identifier)
        let config = NSWorkspace.OpenConfiguration()
        config.activates = false
        config.addsToRecentItems = false
        config.allowsRunningApplicationSubstitution = false
        config.promptsUserIfNeeded = false
        let launched = try await NSWorkspace.shared.openApplication(at: bundle, configuration: config)
        guard launched.bundleIdentifier == identifier,
            launched.bundleURL?.resolvingSymlinksInPath().path == bundle.resolvingSymlinksInPath().path
        else { throw SmokeError(reason: "Launch Services returned a different VoiceOver instance.") }
        return existing.contains(launched) ? nil : launched
    }

    private static func waitForStartup(_ application: NSRunningApplication) async throws -> Bool {
        let clock = ContinuousClock()
        let deadline = clock.now + .seconds(10)
        var confirmedWelcome = false
        var requestedFixtureFocus = false
        while clock.now < deadline {
            if let welcome = welcomeProcess(), !confirmedWelcome {
                // Return accepts only the system VoiceOver welcome dialog.
                try postKey(kVK_Return, pid: welcome)
                confirmedWelcome = true
            } else if NSWorkspace.shared.isVoiceOverEnabled {
                if isFrontmost(application) { return true }
                if !requestedFixtureFocus {
                    _ = application.activate(options: [])
                    requestedFixtureFocus = true
                }
            }
            try await clock.sleep(for: .milliseconds(100))
        }
        return false
    }

    private static func welcomeProcess() -> pid_t? {
        guard let app = NSWorkspace.shared.frontmostApplication,
            app.bundleIdentifier == "com.apple.VoiceOver",
            let path = app.bundleURL?.path, path.hasPrefix("/System/Library/")
        else { return nil }
        let root = AXUIElementCreateApplication(app.processIdentifier)
        let windows = WorkspaceAccessibility.attribute(root, kAXWindowsAttribute) as? [AXUIElement] ?? []
        let welcome = windows.contains { window in
            let title = WorkspaceAccessibility.attribute(window, kAXTitleAttribute) as? String ?? ""
            return title.localizedCaseInsensitiveContains("Welcome to VoiceOver")
        }
        return welcome ? app.processIdentifier : nil
    }

    private static func verifyPhrase(
        for title: String,
        application: NSRunningApplication,
        pasteboard: NSPasteboard
    ) async throws {
        let clock = ContinuousClock()
        let required = normalized(title)
        var copied = false
        try await clock.sleep(for: .milliseconds(180))
        for attempt in 0..<4 {
            guard NSWorkspace.shared.isVoiceOverEnabled, isFrontmost(application),
                WorkspaceAccessibility.focusedTitle(for: application) == title
            else { throw SmokeError(reason: "VoiceOver output requested without \(title) focused in the test window.") }

            if attempt == 1 {
                // Synchronize VoiceOver's cursor to the verified keyboard focus.
                try postKey(kVK_F4, flags: voiceOverModifiers.union([.maskShift, .maskSecondaryFn]))
                try await clock.sleep(for: .milliseconds(350))
            } else if attempt == 2 {
                // Ask VoiceOver to describe the item in its cursor.
                try postKey(kVK_F3, flags: voiceOverModifiers.union(.maskSecondaryFn))
                try await clock.sleep(for: .milliseconds(350))
            }
            let count = pasteboard.changeCount
            // Apple documents VO-Shift-C as copying the last spoken phrase.
            try postKey(kVK_ANSI_C, flags: voiceOverModifiers.union(.maskShift))
            if try await waitUntil(seconds: 1, { pasteboard.changeCount != count }) {
                guard isFrontmost(application), WorkspaceAccessibility.focusedTitle(for: application) == title else {
                    throw SmokeError(reason: "The fixture lost focus while copying VoiceOver output for \(title).")
                }
                if let phrase = pasteboard.string(forType: .string) {
                    copied = true
                    if (" " + normalized(phrase) + " ").contains(" " + required + " ") {
                        print("VoiceOver spoke \(title) for WindowDock PID \(application.processIdentifier): \(phrase)")
                        return
                    }
                }
            }
        }
        guard copied else {
            throw VoiceOverUnavailable(reason: "VoiceOver was enabled, but VO-Shift-C produced no copied phrase in the hosted session.")
        }
        throw SmokeError(reason: "The VoiceOver phrase did not include the focused WindowDock label \(title).")
    }

    private static func postKey(_ code: Int, flags: CGEventFlags = [], pid: pid_t? = nil) throws {
        let source = CGEventSource(stateID: .privateState)
        guard let down = CGEvent(keyboardEventSource: source, virtualKey: CGKeyCode(code), keyDown: true),
            let up = CGEvent(keyboardEventSource: source, virtualKey: CGKeyCode(code), keyDown: false)
        else { throw SmokeError(reason: "Could not create the hosted VoiceOver keyboard event.") }
        down.flags = flags
        up.flags = flags
        if let pid {
            down.postToPid(pid)
            up.postToPid(pid)
        } else {
            down.post(tap: .cghidEventTap)
            up.post(tap: .cghidEventTap)
        }
    }

    private static func isFrontmost(_ application: NSRunningApplication) -> Bool {
        !application.isTerminated && NSWorkspace.shared.frontmostApplication == application
    }

    private static func waitUntil(seconds: Int, _ check: () -> Bool) async throws -> Bool {
        let clock = ContinuousClock()
        let deadline = clock.now + .seconds(seconds)
        while clock.now < deadline {
            if check() { return true }
            try await clock.sleep(for: .milliseconds(60))
        }
        return false
    }

    private static func normalized(_ phrase: String) -> String {
        phrase.folding(options: [.caseInsensitive, .diacriticInsensitive], locale: Locale(identifier: "en_US"))
            .components(separatedBy: CharacterSet.alphanumerics.inverted)
            .filter { !$0.isEmpty }
            .joined(separator: " ")
    }
}
