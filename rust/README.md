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
| Workspace desktop | Compact native shell, individual and bulk capture, overflow tabs, tab naming, layouts, focus and zoom, move and swap, and clean release. Live-window startup matching uses the recorded handle, process start time, and window class. | Capture rules, search, global shortcuts, drag interactions, multi-selection, undo, and full reboot recovery and launchers. |
| Layouts and displays | Grid, master, dual, stack, adaptive, nested split geometry, and deterministic slots. The Windows backend exposes monitor enumeration, multiple workspace hosts, external window placement, and virtual desktop operations. | Wire custom split editing, detached workspaces, linked windows, display profiles, and their controls into the shell. Validate on real multi-monitor and virtual desktop setups. |
| Native window handling | Independent HWND ownership, batch placement, foreground-safe wheel routing, opacity primitives, and a watchdog that restores native state after a crash. | Classic console alternate-buffer input, terminal layout and history, broad application compatibility, and UI controls for appearance and preventing sleep. |
| Profile data | Version 4 settings and group roundtrip, prior schema migration, atomic writes, backups, selective reset, snapshots, and templates. | Expose reset categories, snapshot restore and comparison, and template mapping in the desktop interface. |
| Localization and appearance | Eleven existing locale catalogs, display language selection, and localized workspace controls. Compact native dark and light palettes. | Localize remaining messages and editors. Port the full theme, background, gradient, and notification highlight behavior. |
| Agent sessions | Six hook payload families, protocol frames, metadata outbox, inbox state, and resume verification. | Wire the transports, provider setup, session routing, notification click and terminal pane navigation, MCP, and agent services into all desktop workflows. |
| Projects and delivery | A native development executable and Windows integration tests. | Port project launch, Git task workflows, release checks, update flow, packaging, and uninstall. Run parity checks before switching the Windows release to Rust. |

The Win32 host synchronizes its panes during `WM_WINDOWPOSCHANGED` and keeps foreign HWNDs as owned top-level windows. [Window position message](https://learn.microsoft.com/en-us/windows/win32/winmsg/wm-windowposchanged) · [Top-level window owner API](https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-setwindowlongptrw)
