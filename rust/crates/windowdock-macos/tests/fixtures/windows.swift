import AppKit

let app = NSApplication.shared
app.setActivationPolicy(.regular)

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
app.run()
withExtendedLifetime((first, second)) {}
