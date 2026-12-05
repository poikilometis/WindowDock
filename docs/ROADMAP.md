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

- Native macOS CI verified launch of the extracted app and used Accessibility permission on both Intel and Apple Silicon to discover two AppKit windows, move and focus one, and restore its bounds. Repeat on physical displays at different scales and arrangements. [Native CI run](https://github.com/poikilometis/WindowDock/actions/runs/47511237443) · [macOS fixtures](UNIX-PACKAGING.md#desktop-tests)
- Native Windows fixtures verify mixed DPI awareness, preservation of a native IME context, recovery of a window with compositor-sensitive styles, and rejection of a higher-integrity window before it is changed. Check physical mixed-DPI displays, active IME candidate windows, and application rendering through the [Windows compatibility matrix](WINDOWS-COMPATIBILITY.md).
- Linux and Windows fixtures check localized accessible names and keyboard navigation. Review the 11 interface languages with native speakers and exercise the full workspaces with screen readers on each supported desktop. [Review process](LOCALIZATION.md)
- X11 discovery and shared layout planning have reproducible workloads and measured results. Measure repaint, compositor presentation, and terminal redraw on representative desktops. [Performance notes](../OPTIMIZATION.md)
