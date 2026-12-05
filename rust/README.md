# WindowDock in Rust

The Rust workspace builds WindowDock for Windows x64, Linux, and macOS. Use the published `v0.3.0` release as a reference when checking Windows migration and comparing behavior. [Unix build and fixture instructions](../docs/UNIX-PACKAGING.md)

## Build and run the Windows development version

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
cargo +1.100.0 clippy --locked --workspace --all-targets -- -D warnings
cargo +1.100.0 test --locked --workspace
```

Windows integration tests start their own applications and use temporary profiles. They require a graphical Windows session. Run `./build.ps1 -Test` to run the core and native suites on both toolchains and check the portable package. The CI workflow uses the same scripts.

The portable test script verifies the ZIP, then runs the desktop integration suite against its extracted executable with `WINDOWDOCK_TEST_PACKAGED_EXE`. Individual integration tests also accept the Cargo-built executable.

To exercise Windows Terminal tab and pane routing, use a separate portable Windows Terminal copy with its `.portable` marker. The fixture starts and closes its own terminal window.

```powershell
cargo test --locked -p windowdock-windows --test native_windows -- --terminal-fixture 'D:\Fixtures\Terminal\WindowsTerminal.exe'
```

Run `./build.ps1 -Test -Publish` to build and validate `dist/WindowDock-<version>-rust-win-x64.zip` and its SHA-256 file. The packaged app stores profiles in `data/`. The migration command preserves the executable path and profile of an existing .NET portable installation. [Portable package and migration guide](PORTABLE.md)

Run `./tools/Package-Source.ps1` to archive the committed Rust workspace, lockfile, documentation, build tools, and resources. Extract the source archive and run `cargo check --locked --workspace --all-targets` from its `WindowDock/` directory.

## Validation matrix

| Area | Implemented | Additional validation |
|---|---|---|
| Workspace desktop | Individual, bulk, foreground, and magnet capture. Capture previews, exclusions, overflow tabs, linked windows, and configurable shortcuts. Search finds windows and filters by Git worktree. Drag panels to swap positions, fill an open area, or move a selection into the first free slots of another tab. Drag tabs to reorder them. | Verify physical magnet capture and foreground shortcuts across applications. |
| Layouts and displays | Grid, master, dual, stack, adaptive, custom splits, dividers, limits, and native detached workspace windows. Display profiles restore panel order, sizes, and tab assignments for a matching monitor topology. A tab can be bound to the current Windows virtual desktop. | Validate physical monitor changes, mixed-DPI arrangements, and navigation across two Explorer virtual desktops. |
| Native window handling | Independent HWND ownership, batched placement, inactive hover scrolling, opacity for compatible apps, and a watchdog that restores windows after a crash. The layout viewport clips partially visible panels while preserving their assigned native dimensions. A disposable Windows Terminal fixture exercises tab and pane routing, scrollback, docking, and restoration. | Test additional applications with IME, elevation, or GPU rendering. |
| Profile data | Version 4 settings and groups, migration, atomic writes and backups, selective reset, snapshots, and templates with file, folder, and display mapping. | Exercise migration using a saved multi-monitor configuration on the corresponding hardware. |
| Localization and appearance | Eleven built-in locales, OS display language selection, five themes with live preview, solid/image/GIF/transparent tab backgrounds, and static or flowing gradients for the header, tabs, and panel cards. Confirmed agent navigation highlights the full panel border. | Review the remaining diagnostics and ensure the new dialogs fit all languages at their minimum sizes. |
| Agent sessions | Six project hook integrations, terminal and live-event diagnostics, optional conversation recall, durable local inbox with project headings and an attention filter, confirmed routing, read-only MCP, Copilot and Claude cloud sessions, and summaries through local Ollama. | Exercise live provider hooks, cloud credentials, and Windows notification clicks across the supported providers. |
| Projects | Project and launcher editors, launch previews, startup recovery, Windows shortcuts, and reports for verified, mismatched, or unconfirmed conversations. Create a Git worktree from a saved launcher, look up GitHub or Linear issues, review PR checks and changes, and open a diff from the inbox. | Exercise private elevated launchers, live Linear lookups, and editor fallback on a machine with the supported editors. |
| Delivery | Checked native Windows and Rust-only source archives, checksums, scoped uninstall, explicit migration from the .NET package, and a rollback worker. The updater recognizes stable Rust ZIPs through their `-rust-win-x64.zip` suffix and shows release notes after installation. | Exercise the tagged release workflow and Windows signature once feature and installation checks pass. |

The 11 translation catalogs are UTF-8 JSON files in [windowdock-l10n/locales](crates/windowdock-l10n/locales/). Cargo verifies matching keys and compiles the translations into the executable. Preserve placeholders such as `{0}` and `{agentId}` when editing translations.

Existing OpenCode callbacks can continue sending status after migration. Run **Set up** for OpenCode in the Rust app before using **Test integration** with a plugin installed by the .NET version.

The Win32 host synchronizes its panes during `WM_WINDOWPOSCHANGED` and keeps foreign HWNDs as owned top-level windows. [Window position message](https://learn.microsoft.com/en-us/windows/win32/winmsg/wm-windowposchanged) · [Top-level window owner API](https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-setwindowlongptrw)

The agent pipe is scoped to the executable directory and active profile. It uses a current-user security descriptor on Windows. The desktop publishes notification-area messages through the Windows shell. [Named pipe security](https://learn.microsoft.com/en-us/windows/win32/ipc/named-pipe-security-and-access-rights) · [Notification-area API](https://learn.microsoft.com/en-us/windows/win32/api/shellapi/nf-shellapi-shell_notifyiconw)

The update card uses a rounded native window region so its corners preserve the visible app beneath it. The system takes ownership of that region once the card applies it. [SetWindowRgn](https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-setwindowrgn)
