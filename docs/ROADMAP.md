# Roadmap

WindowDock uses a shared Rust workspace, layout engine, profile format, and agent protocol. [Platform support](PLATFORMS.md) documents the operations available in each desktop session.

## Platform implementation

- Windows x64 has the existing native Win32 interface, embedding, recovery, diagnostics, and portable delivery.
- Linux X11 discovers, focuses, arranges, and embeds live windows. Its native board uses X11 save sets to protect application windows if the docking connection exits.
- Sway on Wayland uses compositor IPC for discovery, focus, and reversible placement of floating windows. Other Wayland compositors need a backend with equivalent controls.
- macOS uses public Accessibility, Core Graphics, and AppKit APIs for window discovery, focus, placement, and restoration. The user grants Accessibility permission to enable controls.
- Linux and macOS use native process identity, direct POSIX launcher arguments, user-private Unix sockets, durable hook delivery, and the shared read-only MCP protocol.
- Native CI and [package tools](UNIX-PACKAGING.md) cover Linux and macOS on x64 and arm64. macOS distribution signing and notarization use a configured Developer ID.

## Verification and further work

- Run the macOS Accessibility fixture on a logged-in Mac and record results at different scale settings and display arrangements. Compact UI checks on Linux and Windows use isolated fixture windows.
- Broaden the [Windows compatibility matrix](WINDOWS-COMPATIBILITY.md) with reproducible cases for elevated windows, mixed DPI, IME composition, and GPU-rendered content.
- Review the 11 interface languages with native speakers and verify keyboard navigation and assistive technology on each supported desktop. [Review process](LOCALIZATION.md)
- Profile discovery, repaint and layout on representative workspaces. [Performance notes](../OPTIMIZATION.md)
