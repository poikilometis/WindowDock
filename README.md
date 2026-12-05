<div align="center">
  <img src="assets/windowdock.png" width="88" height="88" alt="WindowDock logo">
  <h1>
    <picture>
      <source media="(prefers-color-scheme: dark)" srcset="docs/images/windowdock-banner-dark.svg">
      <source media="(prefers-color-scheme: light)" srcset="docs/images/windowdock-banner-light.svg">
      <img src="docs/images/windowdock-banner-light.svg" width="640" alt="WindowDock">
    </picture>
  </h1>
  <p><strong>One workspace for your open terminals and apps</strong></p>

  https://github.com/user-attachments/assets/f9a60bc5-be52-4aaa-8a09-5c505acf3cfb

  <p>Collect your open windows into named tabs and readable layouts.<br>Connect your coding agents to see which session needs input and jump straight to it.</p>

  <a href="https://github.com/poikilometis/WindowDock/releases/latest"><img src="https://img.shields.io/badge/Download-Windows%20x64%20%C2%B7%20portable%20ZIP-0064DC?style=for-the-badge&labelColor=24252A" width="469" height="40" alt="Download WindowDock for Windows x64 (portable ZIP)"></a>

  [![Build](https://github.com/poikilometis/WindowDock/actions/workflows/ci.yml/badge.svg)](https://github.com/poikilometis/WindowDock/actions/workflows/ci.yml)
  [![Delivery](https://github.com/poikilometis/WindowDock/actions/workflows/release.yml/badge.svg)](https://github.com/poikilometis/WindowDock/actions/workflows/release.yml)
  [![Release](https://img.shields.io/github/v/release/poikilometis/WindowDock?color=728e83)](https://github.com/poikilometis/WindowDock/releases)
  [![Windows x64](https://img.shields.io/badge/Windows-x64-64748b?logo=windows)](#requirements)
  [![Rust](https://img.shields.io/badge/Rust-2024-ce412b?logo=rust)](#build-from-source)
  [![Win32](https://img.shields.io/badge/UI-Win32-64748b)](#architecture)
  [![Languages](https://img.shields.io/badge/languages-11-578778)](#languages)
  [![MIT](https://img.shields.io/badge/license-MIT-728e83)](LICENSE)

  [Quick start](#quick-start) · [Features](#workflows) · [Agent integrations](#agent-integrations) · [Changes in 0.4.0](https://github.com/poikilometis/WindowDock/releases/tag/v0.4.0) · [Report a bug](https://github.com/poikilometis/WindowDock/issues/new/choose)
</div>

---

WindowDock groups **existing application windows** into a single workspace. Keep several agent sessions visible, enlarge the one you are working with, and move or minimize the group together. Each application continues to run in its own process.

**The published Windows x64 build supports native docking.** Linux and macOS builds from this source tree use platform-specific window controls. See [platform support](docs/PLATFORMS.md) for what each desktop supports, or [build a Linux or macOS package](docs/UNIX-PACKAGING.md).

## Quick start

1. Download the Windows x64 portable ZIP. [Latest release](https://github.com/poikilometis/WindowDock/releases/latest)
2. Verify the archive's SHA-256 against its accompanying `.sha256` file. Extract **the whole archive** into a folder you can write to, then run `WindowDock.exe`.
3. Use **Add windows** to pick applications, or **Collect windows** to group visible windows in one action.
4. Open **…** for layout, appearance, recovery, projects, and agent settings.

> [!NOTE]
> Version 0.4.0 is the first native Rust release. Upgrading from a .NET portable copy uses a one-time migration command that keeps your profile and executable path. [Migration guide](rust/PORTABLE.md#migrate-a-net-portable-installation)

Close WindowDock to return the docked windows to the desktop while their sessions keep running. See [Updates, profiles, and uninstall](#updates-profiles-and-uninstall) when upgrading an existing copy.

### Linux and macOS

If the release lists packages for your platform, choose x64 or arm64 to match your system. Linux uses a `.deb` on Debian or Ubuntu and a portable `.tar.gz` for manual installation. On macOS, extract the ZIP and open `WindowDock.app`. Verify the download against its `.sha256` file. [Release assets](https://github.com/poikilometis/WindowDock/releases) · [Build and install packages](docs/UNIX-PACKAGING.md)

Use **Add windows** to select live windows and **Arrange windows** to place them in the chosen area. X11 also offers a dedicated docking board. macOS asks for Accessibility permission when you enable window controls. [Linux and macOS quick start](docs/PLATFORMS.md#linux-and-macos)

### Install with Scoop

```powershell
scoop bucket add poikilometis https://github.com/poikilometis/scoop-bucket
scoop install poikilometis/windowdock
```

Scoop adds a Start menu shortcut and the `WindowDock` command. Use `scoop update windowdock` for updates managed by Scoop. [Scoop documentation](https://scoop.sh)

### Requirements

- Windows x64 with a graphical desktop. The release is tested on Windows 11.
- The Rust portable package uses Windows system libraries and includes all interface languages.
- Run WindowDock and the windows it manages at the same privilege level. Use a standard Windows session for everyday docking.

<details>
<summary><strong>Shortcuts and mouse actions</strong></summary>

| Action | Shortcut |
| --- | --- |
| Switch to tabs 1–9 | `Ctrl + Alt + 1…9` |
| Zoom active panel / return | `Ctrl + Alt + Enter` |
| Add open windows | `Ctrl + Alt + A` |
| Search all workspaces | `Ctrl + Alt + K` |
| Undo | `Ctrl + Alt + Z` |
| Minimize / show group | `Ctrl + Alt + D` / `Ctrl + Alt + G` |
| Show or minimize the group | `Ctrl + Alt + Space` |
| Return to the previous active window | `Ctrl + Alt + B` |
| Go to the next agent needing attention | `Ctrl + Alt + J` |
| Capture the foreground window | `Ctrl + Alt + W` |
| New tab while the shell has focus | `Ctrl + N` |
| Search while the shell has focus | `Ctrl + K` |
| Select all panels / undo while the shell has focus | `Ctrl + A` / `Ctrl + Z` |
| Cancel a drag, exit zoom, or dismiss the inbox | `Esc` |
| Zoom panel / return to the current layout | Double-click its header |
| Select multiple panels | `Ctrl` / `Shift` + click headers |

Edit the default bindings in **View → Global shortcuts**, or clear a binding to disable it. The settings list shows shortcuts that Windows reserves or another app has registered.

</details>

## Workflows

### Collect and arrange windows

- **Collect windows** fills the available slots and creates overflow tabs as needed. It skips minimized windows by default. Right-click it to preview the collection, filter by title or app, collect terminals only, include minimized windows, or turn off rule-based destinations for that collection. **Last collection results** lists added, skipped, and excluded windows.
- Turn on the toolbar magnet to capture a window you drag into the workspace. Press `Ctrl+Alt+W` to capture the foreground window. The picker shows the first free position in each available tab and lets you choose **Embed in WindowDock** or **Keep as an external window**. Use **… → Capture rules** to match by process name, executable path, title, or a project folder reported by a hook. Create a rule or exclusion directly from a panel. Enable **Automatically capture matching new windows** for ongoing capture. Exclusions take priority.
- Search both your workspace and open desktop windows with `Ctrl+Alt+K`. Use **Link without docking** to keep an app in its own window and open it from its panel. To return the whole group to the desktop, choose **… → Return all windows and pause capture**.
- Choose a grid, one main window on the left, two main windows on top, or a stack. **Adaptive grid** switches to a stack when space gets tight. Use **Pin beside the stack** to keep a second window visible when there is room. **Layout → Grid columns** offers automatic sizing or 1–6 columns. **Sizes and limit** sets the minimum panel dimensions and a capacity of 1–25 windows per tab.
- Use **Split area** to add a region beside or below a panel. Drag dividers to resize the layout and use **Reset proportions** to restore the default sizes. Choose **Custom layout** to return to saved splits.
- Double-click or right-click a tab to rename it, and drag tabs to reorder them. Scroll the tab strip when it overflows. Double-click a panel header to zoom or return to the layout. The toolbar's **Grid** button shows all panels in an evenly sized automatic grid and closes gaps between them. Drop a panel onto another to swap positions, or move it across tabs to fill the first empty slot. Each tab remembers its last active panel.
- Rename a panel in its menu or select several panels and move them into an existing or new tab, or return them to the desktop together. Use a tab's menu to undock all of its windows at once. **Undo** reverses supported changes. **View → Scroll on hover** keeps keyboard focus in place when you scroll over a compatible window.

### Use multiple displays and layouts

- Right-click a tab and choose **Open tab on display** to show it in a separate window. Detached tabs can stay open when the main window is minimized. Use **Return tab to WindowDock** to bring it back. **Bind to this virtual desktop** assigns a tab to the current Windows virtual desktop. WindowDock can prompt you to switch desktops if a tab is on another desktop.
- Use **View → Move WindowDock to display** to move the main window. **Display profiles** remembers tab placement, panel order, and proportions for each monitor setup. Tabs on a disconnected monitor are available from the main window. Reconnect the matching setup to return to its saved layout.
- Use **Layout → Arrange linked windows on display** to tile linked apps on a display while they keep their original window frames and input. WindowDock reports apps that could not be placed.
- Open **… → Workspaces → Snapshots and templates** to name and preview a local snapshot, then restore one tab or the whole layout. Export a JSON template to share layouts and rules without live window identities or agent session IDs. Import it as new tabs and map its executable paths, folders, backgrounds, and displays to local resources as needed.

### Restore windows and project launches

- Under **… → Workspaces**, choose **Save groups** to record the layout and **Restore available windows** to reconnect running windows to their slots. Enable **Restore on startup** to do this automatically. Open **Pending windows** to check each outcome. **Restore all** also tries configured launchers for missing windows. For an individual window, you can retry it, choose an open match, check its shortcut if available, or choose **Forget** to remove the pending entry.
- Under **… → Projects → Manage projects**, save launch commands with a program, arguments, working folder, and optional environment and title matching. Open a project to preview which windows can be reused and choose whether to start missing commands. A panel's **Link to project command** action associates a running window with its launcher.
- Save the original Windows `.lnk` in **Launch shortcut** when a terminal or app opens through a custom, elevated, or sandboxed launcher. Turn on **Restore on startup** to reopen it. If the shortcut launches a different host, provide its exact startup window title.
- To resume an agent conversation, turn on **Remember agent conversations for recovery** and use a project with supported hooks. Enable the project's startup option, or select **Start missing commands** and **Use configured resume arguments** when opening a project with custom resume arguments. **Pending windows** reports whether the expected session ID was confirmed and offers a saved conversation or a fresh start. [Conversation recovery setup](docs/AGENT-INTEGRATIONS.md#resume-after-a-reboot)
- **Restore terminal workspace** can enable Windows Terminal's own window, tab, and pane persistence in a settings file you select. WindowDock keeps a backup of that file. With automatic reopening enabled, you can retry an ordinary Windows Terminal entry from **Pending windows**. **Save terminal history** captures available scrollback from a classic console or active Windows Terminal pane. Enable automatic text snapshots per panel and read the last capture from its panel or **Workspaces → Pending windows** after a restart. [Terminal layout and history](docs/AGENT-INTEGRATIONS.md#navigate-and-restore-windows-terminal)

### Start a task and review its changes

Install Git and make it available on `PATH`. When a project command or hook supplies a working folder, WindowDock shows the repository and branch and lets you search by worktree. To use an existing checkout, choose it as the command's starting folder. For a Windows `.lnk` launcher, WindowDock sets **Start in** on a temporary copy and uses the shortcut's own arguments and environment.

1. Select **… → Projects → New agent for task**. Choose a repository, base branch, task name, and saved launcher. WindowDock creates a branch and Git worktree and saves its own project so you can relaunch it.
2. Optionally add a GitHub or Linear issue link. In **New agent for task**, use **Load issue** to fetch its title. You can also save or change the issue link in the command editor. GitHub uses authenticated `gh`. Linear uses a read-only API key supplied for the lookup or available as `WINDOWDOCK_LINEAR_API_KEY`.
3. Check a completion in the bell's inbox to see counts of new and changed files. **Review worktree changes** shows staged, unstaged, and untracked changes, plus commits since the starting point for tasks with a saved base commit. Open a comparison in VS Code or a Git patch in Notepad when VS Code is unavailable. Counts describe the entire worktree, including changes made by other agents sharing it.
4. In the review, use **Load PR checks** to see a matching pull request, review status, and check results. Select a failed check and use **Open check** to see its details. [Task issues and review setup](docs/AGENT-INTEGRATIONS.md#task-issues-and-review)

### Change appearance and keep Windows awake

- **… → View → Appearance** previews Graphite, Light, Frosted glass, Clear glass, and animated Light Beams. Open **View → Tab background** to select a color, image, GIF, or transparency. The color picker supports HEX, RGB, HSV, and opacity.
- **View → Color and transparency** styles the toolbar, tabs, and window panels with solid colors or static and animated gradients. Set individual overrides in a panel or tab menu. Window panels also offer a title text color and opacity for compatible docked applications.
- Use **… → Prevent sleep** while WindowDock is open, while a window is in the workspace, or while a connected agent reports that it is working. Windows can still turn off the display.

## Agent integrations

WindowDock supports project-scoped hooks for **Claude Code, Codex, Gemini CLI, GitHub Copilot CLI, Qwen Code, and OpenCode v2**.

1. Open **… → Agent integrations** and select the agent's working folder and provider. Use **Preview** to inspect and copy the proposed changes.
2. Choose **Set up**, restart the agent, and complete its hook review. In Codex, use `/hooks` to review and approve the installed hooks. You can also enable automatic setup per project command.
3. Use **Test integration** to check delivery from the intended terminal and verify which window the callback matched. **Wait for agent event** checks the provider's own hook execution.

Setup preserves unrelated hooks. Use **Remove setup** to remove WindowDock's project callbacks. Custom tools can send status through `agent-status.ps1` or the executable's `--agent-status` command. [Setup, testing, and custom callbacks](docs/AGENT-INTEGRATIONS.md)

### Find the session that needs you

The toolbar bell opens **Inbox** for unread requests, errors, and completions, **History** for up to 250 events from the past 30 days, and **Live** for current sessions. Mark an entry read or snooze it for 15 minutes. Events queued locally while WindowDock was closed appear after startup.

Select an entry or use `Ctrl+Alt+J` to reach an agent. When several sessions share one Windows Terminal window, open **Agent integrations → Sessions** to bind each session to a panel and a uniquely named terminal tab or pane.

Enable **View → Agent notifications in Windows** for background alerts, with an optional completion alert. Clicking a hook notification highlights its destination for four seconds. The entry stays unread until WindowDock confirms the transition. Use **Rebind** if the session moved or **Restore window** if its window closed. Cloud agent alerts open the matched session in **Cloud agents**. [Agent routing and privacy](docs/AGENT-INTEGRATIONS.md#routing-and-privacy)

### Connect optional agent services

Open **… → Agent services** for these integrations. [Credentials and setup](docs/AGENT-INTEGRATIONS.md#agent-services)

| Service | What you can do |
| --- | --- |
| GitHub Copilot cloud agent | See existing tasks for selected repositories and open a task or its pull request. |
| Claude Managed Agents | See session activity, filter for work that needs attention, and open the session in Claude Console. |
| Ollama | Preview agent events and Git filenames, then generate a summary with an installed model. WindowDock verifies the model and asks Ollama to run it locally. |
| Local MCP | Enable the integration and copy its VS Code configuration for read-only access to the active profile's workspaces and agent statuses. The MCP client connects over stdio and WindowDock uses a same-user named pipe. |

## Updates, profiles, and uninstall

Use **Update** in the toolbar to check for a stable Windows x64 release. WindowDock checks on startup and every four hours. The update card links to the changelog and returns after 24 hours or the next launch if dismissed. Choose **Install** to verify the ZIP and restart in the same folder with your saved groups and settings. WindowDock opens a **What's new** tab afterward.

For a manual upgrade within the Rust builds, back up the active profile, close WindowDock, and extract the full archive into the existing program folder. Keep `data/` or continue launching with your custom profile path. Keeping the executable path lets already configured hooks find it. If you move it, run **Agent integrations → Set up** again. Use `scoop update windowdock` for installations managed by Scoop.

To switch an existing .NET portable installation to Rust, close it and run `--migrate-portable` from the extracted Rust package. Migration keeps the original executable path and profile, and saves the previous program files for rollback. [Portable migration guide](rust/PORTABLE.md#migrate-a-net-portable-installation)

### Reset profile data

Choose **… → Clear profile data** and select the categories to reset. For example, choose **Window positions and layouts** to reset the arrangement, **Startup launches** to stop automatic launches while keeping saved commands, or **Pending windows** to forget windows waiting to reconnect.

You can also reset all saved windows, projects and shortcuts, capture rules, appearance, app preferences, agent data, terminal text snapshots, workspace snapshots, and logs. Select every category for a fresh profile. **Clear and restart** returns connected windows to the desktop while WindowDock clears the selected data in the active profile. Use **Remove setup** in each configured project to remove WindowDock's callbacks.

### Uninstall a portable copy

Run `.\Uninstall-WindowDock.ps1` from the extracted folder in Windows PowerShell 5.1 or PowerShell 7. It closes that copy, returns docked windows to the desktop, and removes its packaged files while keeping `data/`. Add `-RemoveData` to remove that profile as well, or `-WhatIf` to preview either operation. The script follows the current ZIP's file list.

To undo hook setup before removal, use **… → Agent integrations → Remove setup** in each configured project. Profiles selected with `--data-dir` or `WINDOWDOCK_DATA_DIR` are managed separately. Use `scoop uninstall windowdock` for installations managed by Scoop.

## Languages

The interface follows your **OS display language at startup**, with English as the fallback.

| Language | Resource code | Examples |
| --- | --- | --- |
| English | `en` | `en-US`, `en-GB` |
| Русский | `ru` | `ru-RU` |
| Español | `es` | `es-ES`, `es-MX` |
| Tiếng Việt | `vi` | `vi-VN` |
| 繁體中文 · Traditional Chinese | `zh-Hant` | `zh-TW`, `zh-HK`, `zh-MO` |
| 简体中文 · Simplified Chinese | `zh-Hans` | `zh-CN`, `zh-SG` |
| ไทย | `th` | `th-TH` |
| 日本語 | `ja` | `ja-JP` |
| 한국어 | `ko` | `ko-KR` |
| Deutsch | `de` | `de-DE`, `de-CH` |
| Türkçe | `tr` | `tr-TR` |

For a different interface language, launch `WindowDock.exe --language de` or set `WINDOWDOCK_LANGUAGE=de` before starting it. Restart WindowDock to apply a language change. [Translation instructions](docs/LOCALIZATION.md)

## Versioning

Run `WindowDock.exe --version` to see the installed version. New features advance the minor version and compatible fixes advance the patch version. Beta and RC suffixes identify test releases. [Changelog](docs/CHANGELOG.md) · [Versioning policy](docs/VERSIONING.md)

## Builds and releases

CI checks both supported Rust toolchains and tests the desktop against the extracted Windows x64 package. A matching version tag builds and publishes portable and source ZIPs with SHA-256 checksums and GitHub provenance attestations. [Publishing and delivery](docs/PUBLISHING.md)

### Follow WindowDock

Use **Watch → Custom → Releases** on GitHub to get notified when a new version ships. [Latest release notes](https://github.com/poikilometis/WindowDock/releases/latest)

Share how you organize your terminals and apps. If an app is difficult to dock, include its name, your Windows version, and the layout you tried. [Discussions](https://github.com/poikilometis/WindowDock/discussions)

## Build from source

On Windows x64, install Rust through rustup, the Visual Studio C++ Build Tools, a Windows SDK, Git, and PowerShell 7. The checkout selects its Rust toolchain from `rust-toolchain.toml` and resolves dependencies from `Cargo.lock`.

```powershell
git clone https://github.com/poikilometis/WindowDock.git
cd WindowDock
.\build.ps1 -Test
```

To build and test a portable Windows distribution:

```powershell
.\build.ps1 -Publish -Test
```

The build writes `dist/WindowDock-<version>-rust-win-x64.zip` and its SHA-256 file. The ZIP contains `WindowDock.exe`, the hook files, the uninstall script, and licensing notices. Run `./tools/Package-Source.ps1` to archive the committed Rust workspace. [Rust development and packaging](rust/README.md)

<details>
<summary><strong>Direct build and isolated test commands</strong></summary>

```powershell
cargo build --locked --release -p windowdock-desktop
cargo fmt --all -- --check
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo test --locked --workspace
```

The core suite covers layouts, persistence, group restore, rules, hooks, IPC, and localization. The Windows desktop suite creates disposable fixture applications and isolated profiles. Use an interactive Windows desktop for native tests.

Use a separate profile for manual UI testing.

```powershell
.\target\release\windowdock.exe --data-dir .\artifacts\manual-profile --language en
```

</details>

## Architecture

| Crates | Responsibility |
| --- | --- |
| `windowdock-desktop` | Native Win32 shell, panels, dialogs, shortcuts, and desktop integration tests |
| `windowdock-windows` | Window ownership, batched placement, clipping, focus, scrolling, terminal control, and recovery |
| `windowdock-layout`, `windowdock-profile` | Workspace geometry, local profile, migration, snapshots, and display profiles |
| `windowdock-projects`, `windowdock-agent`, `windowdock-hook-setup` | Project launch, Git worktrees, agent routing, local IPC, and hook setup |
| `windowdock-services`, `windowdock-updates` | Optional services, portable packaging, migration, updates, and rollback |
| `windowdock-appearance`, `windowdock-l10n` | Window styling, image decoding, animation, and locale catalogs |

## Limits and recovery

Some protected, fullscreen, and GPU-rendered apps work best as linked windows. Support for popups, IME, and scrolling depends on the application and its window host. Windows permissions govern which apps WindowDock can manage.

Normal shutdown restores native window state. A local recovery journal and guardian process attempt restoration after an unexpected exit. Keep the application folder and `data` available during recovery.

## Data and privacy

The portable app stores its profile next to the executable in `data/`. `settings.json` holds preferences, rules, and projects. `groups.json` holds saved windows. Other profile files include local backups, the agent inbox and outbox, workspace snapshots, terminal text, and recovery data. Use `--data-dir <folder>` or `WINDOWDOCK_DATA_DIR` for a separate profile.

The core workspace features run locally. Hooks send status and routing metadata over a profile-specific local channel. Conversation recovery retains session identifiers and working folders when enabled. Terminal text snapshots are a separate option in `data/terminal-history/`. For private or sandboxed terminals, use a profile path accessible to both WindowDock and the hook. [Agent data and privacy](docs/AGENT-INTEGRATIONS.md#routing-and-privacy) · [Security reporting](SECURITY.md)

## Documentation

[Agent integrations](docs/AGENT-INTEGRATIONS.md) · [Translations](docs/LOCALIZATION.md) · [Performance notes](OPTIMIZATION.md) · [Roadmap](docs/ROADMAP.md) · [Versioning](docs/VERSIONING.md) · [Changelog](docs/CHANGELOG.md) · [Contributing](CONTRIBUTING.md)

## Contributing

Bug reports, compatibility findings, translations, and focused pull requests are welcome. See the contribution guide for the development workflow, native-window testing, and handling private workspace data. [Contribution guide](CONTRIBUTING.md)

## License

WindowDock uses the MIT License. Packaged Rust builds include `THIRD-PARTY-NOTICES.txt` and the Rust standard-library notices. [MIT License](LICENSE)
