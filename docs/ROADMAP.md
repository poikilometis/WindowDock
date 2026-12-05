# Roadmap

WindowDock uses a shared Rust workspace, layout engine, profile format, and agent protocol. [Platform support](PLATFORMS.md) documents the operations available in each desktop session.

## Platform implementation

- Windows x64 has the existing native Win32 interface, embedding, recovery, diagnostics, and portable delivery.
- Linux X11 discovers, focuses, arranges, and embeds live windows. Its native board uses X11 save sets to protect application windows if the docking connection exits.
- Sway on Wayland uses compositor IPC for discovery, focus, and reversible placement of floating windows. Other Wayland compositors need a backend with equivalent controls.
- macOS uses public Accessibility, Core Graphics, and AppKit APIs for window discovery, focus, placement, and restoration. The user grants Accessibility permission to enable controls.
- Linux and macOS use native process identity, direct POSIX launcher arguments, user-private Unix sockets, durable hook delivery, and the shared read-only MCP protocol.
- Native CI and [package tools](UNIX-PACKAGING.md) cover Linux and macOS on x64 and arm64. The tag workflow verifies Linux packages for publication and includes macOS archives when Developer ID signing and notarization are configured.

## Verification and further work

- Native macOS CI verified launch of the extracted app and used Accessibility permission on both Intel and Apple Silicon to discover two AppKit windows, move and focus one, and restore its bounds. Repeat on physical displays at different scales and arrangements. [Native CI run](https://github.com/poikilometis/WindowDock/actions/runs/47511237443) · [macOS fixtures](UNIX-PACKAGING.md#desktop-tests)
- Native Windows fixtures verify mixed DPI awareness, preservation of a native IME context, DirectComposition pixel updates through docking and recovery, and rejection of a higher-integrity window before it is changed. Check physical mixed-DPI displays, active IME candidate windows, and applications that use hardware graphics acceleration through the [Windows compatibility matrix](WINDOWS-COMPATIBILITY.md).
- Linux, Windows, and macOS fixtures check localized accessible names and keyboard navigation. Orca and NVDA also verify spoken workspace actions in English, with Orca covering isolated X11 and Sway sessions. Review the 11 interface languages with native speakers and repeat the screen-reader scenarios with native voices and additional applications. [Review process](LOCALIZATION.md)
- X11 discovery, board repaint, and shared layout planning have reproducible workloads and measured results. Repeat rendering and terminal redraw measurements on representative physical desktops. [Performance notes](../OPTIMIZATION.md)
