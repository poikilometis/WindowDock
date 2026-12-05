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

Run `./rust/tools/Package-Windows.ps1` to build a standalone Windows x64 ZIP and its SHA-256 file in `dist/rust/`. The packaged app uses the `data/` profile convention. Its migration command preserves the original executable path and the existing profile. [Portable package and migration guide](PORTABLE.md)

## Migration status

| Area | Implemented | Remaining for parity |
|---|---|---|
| Workspace desktop | Individual and bulk capture, previews and skip reports, overflow tabs, configurable global shortcuts, window search, rule-based capture and exclusions, foreground capture, magnet capture, linked windows, and layout undo. Startup reconnects unique live matches. | Verify physical magnet and foreground capture. Add worktree-specific search, drag panel reordering, and multi-selection. |
| Layouts and displays | Grid, master, dual, stack, adaptive, saved custom splits, resize dividers, configurable window sizes and tab capacity, and linked-window placement on a chosen display. The main window can move between displays. | Add detached workspace windows with display profiles and virtual desktop controls. Verify physical monitor changes and mixed-DPI setups. |
| Native window handling | Independent HWND ownership, batch placement, foreground-safe wheel routing, classic console alternate-buffer wheel input and history, and a watchdog that restores native state after a crash. Terminal history, Windows Terminal layout controls, and conditional sleep prevention are available from the UI. | Validate terminal pane routing on the installed Windows Terminal, broaden application compatibility, and wire opacity settings. |
| Profile data | Version 4 settings and group roundtrip, prior schema migration, atomic writes and backups, selective reset with a normal restart, snapshot comparison and full or single-tab restore, and template file, folder, and display mapping. | Verify migration of display assignments against the full detached workspace UI. |
| Localization and appearance | Eleven existing locale catalogs, display language selection, localized workspace controls, native dark and light palettes, and an animated pane-header highlight after confirmed navigation. | Localize remaining messages and editors. Port the full theme, background, gradient, and pane-border appearance. |
| Agent sessions | Six project hook integrations, durable local inbox, confirmed panel routing, a compact inbox popup, opt-in read-only MCP, Copilot and Claude cloud sessions, and a preview for summaries through local Ollama. | Run provider hook diagnostics and cloud flows with real services, verify Windows notification delivery, and polish recovery reports and retry controls. |
| Projects | Launch saved commands with optional hook setup, reopen Windows shortcuts, verify the expected conversation, and create Git worktrees and inspect their changes in the library. | Wire Git task creation and review into the app, complete project editing and issue lookups. |
| Delivery | Native ZIP packaging, checksums, scoped uninstall, explicit migration from the .NET package, update prompts, rollback worker, and an active release-notes tab after installation. | Exercise release publication after the rest of the features pass parity checks. |

The Win32 host synchronizes its panes during `WM_WINDOWPOSCHANGED` and keeps foreign HWNDs as owned top-level windows. [Window position message](https://learn.microsoft.com/en-us/windows/win32/winmsg/wm-windowposchanged) · [Top-level window owner API](https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-setwindowlongptrw)

The agent pipe is scoped to the executable directory and active profile. It uses a current-user security descriptor on Windows. The desktop publishes notification-area messages through the Windows shell. [Named pipe security](https://learn.microsoft.com/en-us/windows/win32/ipc/named-pipe-security-and-access-rights) · [Notification-area API](https://learn.microsoft.com/en-us/windows/win32/api/shellapi/nf-shellapi-shell_notifyiconw)

The update card uses a rounded native window region so its corners preserve the visible app beneath it. The system takes ownership of that region once the card applies it. [SetWindowRgn](https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-setwindowrgn)
