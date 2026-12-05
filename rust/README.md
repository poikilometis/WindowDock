# WindowDock in Rust

The rewrite targets the features and Windows x64 behavior of WindowDock 0.3.0. Use the existing release to compare application behavior and file formats.

## Build and run the development version

Use the x64 MSVC Rust toolchain with the Visual Studio C++ build tools and Windows SDK. The workspace pins Rust 1.100.1 and supports Rust 1.100.0. All the commands below run from the repository root.

```powershell
cargo build --locked --release -p windowdock-desktop
.\target\release\windowdock.exe
```

By default the development build stores profiles in `data-rust` next to the executable. Use `--data-dir` to test with a separate copy of a profile and `--language ru` to try a locale. A clean startup can reconnect the still-running windows identified in that profile. Use disposable test windows when trying collection and recovery.

```powershell
cargo fmt --all -- --check
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo test --locked --workspace
cargo +1.100.0 test --locked --workspace
```

Windows integration tests start their own applications and use temporary profiles. They require a graphical Windows session.

## Migration status

| Area | Implemented | Remaining for parity |
|---|---|---|
| Workspace desktop | Compact native shell, individual and bulk capture, overflow tabs, tab naming, layouts, focus and zoom, move and swap, and clean release. Startup reconnects unique live matches. Saved projects and configured shortcuts can launch missing windows. Pending roles can be matched manually. | Capture rules, search, global shortcuts, drag interactions, multi-selection, undo, and the full project and recovery editors. |
| Layouts and displays | Grid, master, dual, stack, adaptive, nested split geometry, and deterministic slots. The Windows backend exposes monitor enumeration, multiple workspace hosts, external window placement, and virtual desktop operations. | Wire custom split editing, detached workspaces, linked windows, display profiles, and their controls into the shell. Validate on real multi-monitor and virtual desktop setups. |
| Native window handling | Independent HWND ownership, batch placement, foreground-safe wheel routing, classic console alternate-buffer wheel input and history, and a watchdog that restores native state after a crash. Terminal history, Windows Terminal layout controls, and conditional sleep prevention are available from the UI. | Validate terminal pane routing on the installed Windows Terminal, broaden application compatibility, and wire opacity settings. |
| Profile data | Version 4 settings and group roundtrip, prior schema migration, atomic writes, backups, selective reset, snapshots, and templates. | Expose reset categories, snapshot restore and comparison, and template mapping in the desktop interface. |
| Localization and appearance | Eleven existing locale catalogs, display language selection, localized workspace controls, native dark and light palettes, and an animated pane-header highlight after confirmed navigation. | Localize remaining messages and editors. Port the full theme, background, gradient, and pane-border appearance. |
| Agent sessions | Windows pipe compatible with the 0.3.0 protocol, preview and install/remove for six hook integrations, durable offline inbox delivery, panel routing, compact inbox popup, and confirmation before marking opened events as read. | Real-provider hook diagnostics, Windows notification delivery checks, detailed recovery outcomes and retry controls, MCP, and agent services. |
| Projects and delivery | Launch saved project commands with optional hook setup, reopen original Windows shortcuts, verify the expected conversation, create Git worktrees and inspect their changes in the library. The executable carries Windows version metadata and the app icon. The update backend checks releases, validates archives, stages replacements, and can roll back. The desktop implements the update worker and startup readiness entry points. | Wire Git task creation and review, update prompts and release notes into the app. Migrate packaging and uninstall, then validate the full update and release workflows. |

The Win32 host synchronizes its panes during `WM_WINDOWPOSCHANGED` and keeps foreign HWNDs as owned top-level windows. [Window position message](https://learn.microsoft.com/en-us/windows/win32/winmsg/wm-windowposchanged) · [Top-level window owner API](https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-setwindowlongptrw)

The agent pipe is scoped to the executable directory and active profile. It uses a current-user security descriptor on Windows. The desktop publishes notification-area messages through the Windows shell. [Named pipe security](https://learn.microsoft.com/en-us/windows/win32/ipc/named-pipe-security-and-access-rights) · [Notification-area API](https://learn.microsoft.com/en-us/windows/win32/api/shellapi/nf-shellapi-shell_notifyiconw)
