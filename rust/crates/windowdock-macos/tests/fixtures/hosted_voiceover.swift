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

        let outcome: Result<Void, Error>
        do {
            if !alreadyEnabled {
                try postKey(kVK_F5, flags: .maskCommand)
                try await waitForStartup(application)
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
                guard try await waitUntil(seconds: 6, { !workspace.isVoiceOverEnabled }) else {
                    throw SmokeError(reason: "The VoiceOver session started by this test did not stop.")
                }
                print("Stopped the VoiceOver session started by this test.")
            } else if let welcome = welcomeProcess() {
                try postKey(kVK_Escape, pid: welcome)
            }
        }
        try outcome.get()
    }

    private static func waitForStartup(_ application: NSRunningApplication) async throws {
        let clock = ContinuousClock()
        let deadline = clock.now + .seconds(10)
        var confirmedWelcome = false
        while clock.now < deadline {
            if let welcome = welcomeProcess(), !confirmedWelcome {
                // Return accepts only the system VoiceOver welcome dialog.
                try postKey(kVK_Return, pid: welcome)
                confirmedWelcome = true
            } else if NSWorkspace.shared.isVoiceOverEnabled && isFrontmost(application) {
                return
            }
            try await clock.sleep(for: .milliseconds(100))
        }
        if NSWorkspace.shared.isVoiceOverEnabled {
            throw VoiceOverUnavailable(reason: "VoiceOver started, but the hosted session did not return focus to WindowDock after startup.")
        }
        throw VoiceOverUnavailable(reason: "The hosted WindowServer did not enable VoiceOver after Command-F5 with event posting granted.")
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
