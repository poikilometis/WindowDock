# Platform support

| Capability | Windows | Linux X11 | Sway on Wayland | macOS |
|---|---|---|---|---|
| Discover live windows | Win32 | X11 | Sway IPC | Accessibility |
| Focus a selected window | Yes | Yes | Yes | Accessibility |
| Arrange external windows | Yes | Yes | Existing floating windows | Resizable windows allowed by the application |
| Embed foreign windows | Native Win32 host | Native X11 board | Unavailable | Unavailable |
| Clip an embedded window | Yes | X Shape extension | Unavailable | Unavailable |
| Change foreign-window opacity | Yes | With a compositor | Unavailable | Unavailable |
| Forward scroll to an inactive window | Yes | Use the application's own scrolling on the board | Unavailable | Unavailable |
| Register a global capture hotkey | Yes | X11 keyboard grab, opt-in | Configure shortcuts in the compositor | Unavailable |
| Restore placement changed by WindowDock | Yes | Yes | Floating placement | While the original window remains available |

Use `windowdock --platform-capabilities` to see the capabilities detected for the current session on Unix. The Diagnostics page shows the same flags and can copy a report without window titles or profile contents. Some applications restrict window movement or focus even when their desktop supports those operations.

## Linux and macOS

Build from source with the pinned Rust toolchain, or follow [the native packaging instructions](UNIX-PACKAGING.md).

```sh
cargo run --locked -p windowdock-desktop -- --platform-capabilities
cargo run --locked -p windowdock-desktop -- --data-dir "$HOME/windowdock-workspace"
```

Copy `WindowDock.integration.json` beside the executable before setting up hooks from a source build. The native packages install it automatically.

1. Pick visible windows under **Add windows** and add them to the selected tab. Tabs retain their assigned slots and spill into a new tab at capacity.
2. Select an area under **Layout area** and choose **Arrange windows**. On X11, **Dock to board** embeds the selected tab's windows in a native board.
3. Use **Open** to focus a window or **Return window to desktop** to restore placement. After reopening WindowDock, a saved role reconnects when the live window matches unambiguously. Use **Link** to choose a window for a pending role.
4. Configure project launchers and agent hooks under **Projects**. Local hooks send status to the current profile. The agent page keeps requests and completions in its inbox.

Linux uses `$XDG_DATA_HOME/windowdock` when `XDG_DATA_HOME` is an absolute path, and `~/.local/share/windowdock` otherwise. macOS uses `~/Library/Application Support/WindowDock`. Both accept `--data-dir` and `WINDOWDOCK_DATA_DIR`. Use a separate profile while testing and close another instance before opening the same workspace.

## Window system details

### X11

Opens an X11 connection using the session display. The owned docking board protects foreign clients through the server save set. Closing the board restores their placement. A window manager can limit focus and movement. Profiles do not persist a native X11 window ID as a cross-session identity.

### Wayland

WindowDock connects to a user-owned Sway socket. It keeps tiled trees and fullscreen containers in their original layout by offering geometric arrangement for windows already floating. Other compositors differ in their external-window protocols, so the app reports the controls available for the connected backend. See [Sway IPC](https://github.com/swaywm/sway/blob/master/sway/sway-ipc.7.scd).

### macOS

Choose **Allow Accessibility access** in the WindowDock toolbar. Enable WindowDock under **System Settings → Privacy & Security → Accessibility** and refresh window discovery. The backend checks that the target window still belongs to the same live application before applying a change and uses Accessibility coordinates in screen points. [Apple Accessibility API](https://developer.apple.com/documentation/applicationservices/axuielement_h)

The native macOS fixture needs an interactive Mac with Accessibility permission. Its runner and the notarization steps are described in [Unix packaging](UNIX-PACKAGING.md).
