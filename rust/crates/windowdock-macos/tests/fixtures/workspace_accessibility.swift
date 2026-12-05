import AppKit
import ApplicationServices
import Carbon.HIToolbox

@MainActor
enum WorkspaceAccessibility {
    struct Catalog {
        let language: String
        let labels: [String: String]
    }

    private struct Control: Hashable {
        let title: String
        let role: String
    }

    private static let workspaceControls = [
        ("MainWindowCommands.Workspaces", "AXCheckBox"),
        ("MainWindowCommands.Projects", "AXCheckBox"),
        ("Workflow.AgentActivity", "AXCheckBox"),
        ("ProfileReset.Diagnostics", "AXCheckBox"),
        ("WorkspaceSession.NewTab", "AXButton"),
        ("MainWindowCommands.RenameTab", "AXTextField"),
        ("MainWindowCommands.FindWindow", "AXTextField"),
        ("MainWindowCommands.Layout", "AXPopUpButton"),
    ]

    static var isTrusted: Bool { AXIsProcessTrusted() }
    static var canPostKeyboard: Bool { CGPreflightPostEventAccess() }

    static func catalogs(at directory: URL) throws -> [Catalog] {
        let paths = try FileManager.default.contentsOfDirectory(at: directory, includingPropertiesForKeys: nil)
            .filter { $0.pathExtension == "json" }
            .sorted { $0.lastPathComponent < $1.lastPathComponent }
        guard !paths.isEmpty else { throw SmokeError(reason: "No workspace catalogs found.") }
        return try paths.map { path in
            let labels = try JSONDecoder().decode([String: String].self, from: Data(contentsOf: path))
            return Catalog(language: path.deletingPathExtension().lastPathComponent, labels: labels)
        }
    }

    static func verify(
        _ catalog: Catalog,
        application: NSRunningApplication,
        keyboard: Bool,
        onFocus: (@MainActor (String) async throws -> Void)? = nil
    ) async throws {
        let language = catalog.language
        let expected = try Set(workspaceControls.map { key, role in
            guard let title = catalog.labels[key], !title.isEmpty else {
                throw SmokeError(reason: "\(language): missing catalog label \(key).")
            }
            return Control(title: title, role: role)
        })
        let root = AXUIElementCreateApplication(application.processIdentifier)
        let window = try await waitFor("\(language): WindowDock is missing from the AX window list.") {
            (attribute(root, kAXWindowsAttribute) as? [AXUIElement])?
                .first { (attribute($0, kAXTitleAttribute) as? String) == "WindowDock" }
        }

        var target = CGSize(width: 500, height: 345)
        guard let size = AXValueCreate(.cgSize, &target) else {
            throw SmokeError(reason: "\(language): could not create the compact window dimensions.")
        }
        let resized = AXUIElementSetAttributeValue(window, kAXSizeAttribute as CFString, size)
        guard resized == .success else {
            throw SmokeError(reason: "\(language): resizing the fixture window failed (\(resized.rawValue)).")
        }
        let viewport = try await waitFor("\(language): WindowDock did not reach compact size.") {
            frame(window).flatMap { bounds in
                (abs(bounds.width - target.width) <= 1 && abs(bounds.height - target.height) <= 1) ? bounds : nil
            }
        }

        var missing = expected
        do {
            _ = try await waitFor("\(language): workspace names did not appear in the Accessibility tree.") {
                missing = expected.subtracting(controls(in: window))
                return missing.isEmpty ? true : nil
            }
        } catch {
            throw SmokeError(reason: "\(error.localizedDescription) Missing: \(describe(missing)).")
        }
        print("\(language): \(expected.count) compact workspace AX names and roles verified.")

        if keyboard {
            _ = try await waitFor("\(language): WindowDock did not become the foreground app.") {
                application.isActive ? true : nil
            }
            try await checkTabOrder(
                expected, root: root, application: application, viewport: viewport, language: language, onFocus: onFocus
            )
        }
    }

    private static func checkTabOrder(
        _ expected: Set<Control>,
        root: AXUIElement,
        application: NSRunningApplication,
        viewport: CGRect,
        language: String,
        onFocus: (@MainActor (String) async throws -> Void)?
    ) async throws {
        let clock = ContinuousClock()
        let pid = application.processIdentifier
        let source = CGEventSource(stateID: .privateState)
        var missing = expected
        for _ in 0..<80 {
            if let focused = focusedElement(root) {
                if let control = control(focused), missing.contains(control) {
                    _ = try await waitFor("\(language): Tab focused \(control.title) outside the compact viewport.") {
                        frame(focused).flatMap { bounds in
                            !bounds.isEmpty && viewport.insetBy(dx: -1, dy: -1).contains(bounds) ? true : nil
                        }
                    }
                    try await onFocus?(control.title)
                    missing.remove(control)
                }
            }
            if missing.isEmpty {
                print("\(language): Tab reached all \(expected.count) named workspace controls inside the compact viewport.")
                return
            }
            guard !application.isTerminated, NSRunningApplication(processIdentifier: pid) == application,
                NSWorkspace.shared.frontmostApplication?.processIdentifier == pid,
                let down = CGEvent(keyboardEventSource: source, virtualKey: CGKeyCode(kVK_Tab), keyDown: true),
                let up = CGEvent(keyboardEventSource: source, virtualKey: CGKeyCode(kVK_Tab), keyDown: false)
            else { throw SmokeError(reason: "\(language): the fixture lost focus before posting Tab.") }
            down.postToPid(pid)
            up.postToPid(pid)
            try await clock.sleep(for: .milliseconds(60))
        }
        throw SmokeError(reason: "\(language): Tab did not reach \(describe(missing)).")
    }

    static func attribute(_ element: AXUIElement, _ name: String) -> CFTypeRef? {
        var value: CFTypeRef?
        return AXUIElementCopyAttributeValue(element, name as CFString, &value) == .success ? value : nil
    }

    static func focusedTitle(for application: NSRunningApplication) -> String? {
        focusedElement(AXUIElementCreateApplication(application.processIdentifier))
            .flatMap(control)?.title
    }

    private static func focusedElement(_ root: AXUIElement) -> AXUIElement? {
        guard let value = attribute(root, kAXFocusedUIElementAttribute), CFGetTypeID(value) == AXUIElementGetTypeID()
        else { return nil }
        return (value as! AXUIElement)
    }

    private static func control(_ element: AXUIElement) -> Control? {
        guard let title = attribute(element, kAXTitleAttribute) as? String, !title.isEmpty,
            let role = attribute(element, kAXRoleAttribute) as? String
        else { return nil }
        return Control(title: title, role: role)
    }

    private static func controls(in window: AXUIElement) -> Set<Control> {
        var nodes = [window]
        var controls = Set<Control>()
        // Inspect only the fixture window's tree and bound traversal if an adapter repeats nodes.
        for _ in 0..<512 {
            guard let node = nodes.popLast() else { break }
            if let named = control(node) { controls.insert(named) }
            nodes.append(contentsOf: (attribute(node, kAXChildrenAttribute) as? [AXUIElement]) ?? [])
        }
        return controls
    }

    private static func frame(_ element: AXUIElement) -> CGRect? {
        guard let position = attribute(element, kAXPositionAttribute), CFGetTypeID(position) == AXValueGetTypeID(),
            let size = attribute(element, kAXSizeAttribute), CFGetTypeID(size) == AXValueGetTypeID()
        else { return nil }
        var point = CGPoint.zero
        var dimensions = CGSize.zero
        guard AXValueGetValue(position as! AXValue, .cgPoint, &point),
            AXValueGetValue(size as! AXValue, .cgSize, &dimensions)
        else { return nil }
        return CGRect(origin: point, size: dimensions)
    }

    private static func waitFor<T>(_ reason: String, sample: () -> T?) async throws -> T {
        let clock = ContinuousClock()
        let deadline = clock.now + .seconds(6)
        while clock.now < deadline {
            if let result = sample() { return result }
            try await clock.sleep(for: .milliseconds(60))
        }
        throw SmokeError(reason: reason)
    }

    private static func describe(_ controls: Set<Control>) -> String {
        controls.map { "\($0.role) ‘\($0.title)’" }.sorted().joined(separator: ", ")
    }
}
