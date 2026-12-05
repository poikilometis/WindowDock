import AppKit

guard CommandLine.arguments.count == 2 else { exit(EXIT_FAILURE) }
let ready = URL(fileURLWithPath: CommandLine.arguments[1])
let app = NSApplication.shared
if app.activationPolicy() != .regular && !app.setActivationPolicy(.regular) {
    FileHandle.standardError.write(Data("AppKit rejected the fixture activation policy.\n".utf8))
    exit(EXIT_FAILURE)
}

func makeWindow(title: String, x: CGFloat, y: CGFloat) -> NSWindow {
    let panel = NSWindow(
        contentRect: NSRect(x: x, y: y, width: 420, height: 280),
        styleMask: [.titled, .closable, .resizable, .miniaturizable],
        backing: .buffered,
        defer: false
    )
    panel.title = title
    panel.isReleasedWhenClosed = false
    panel.orderFront(nil)
    return panel
}

let first = makeWindow(title: "WindowDock Fixture A", x: 70, y: 170)
let second = makeWindow(title: "WindowDock Fixture B", x: 210, y: 200)
first.makeKeyAndOrderFront(nil)
DispatchQueue.main.async {
    do {
        try Data().write(to: ready, options: .atomic)
    } catch {
        FileHandle.standardError.write(Data("Could not report fixture readiness: \(error.localizedDescription)\n".utf8))
        exit(EXIT_FAILURE)
    }
}
app.run()
withExtendedLifetime((first, second)) {}
