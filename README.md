<div align="center">
  <img src="assets/windowdock.png" width="88" height="88" alt="WindowDock logo">
  <h1>
    <picture>
      <source media="(prefers-color-scheme: dark)" srcset="docs/images/windowdock-banner-dark.svg">
      <source media="(prefers-color-scheme: light)" srcset="docs/images/windowdock-banner-light.svg">
      <img src="docs/images/windowdock-banner-light.svg" width="640" alt="WindowDock">
    </picture>
  </h1>
  <p><strong>One Windows workspace for your open terminals and apps</strong></p>

  https://github.com/user-attachments/assets/f9a60bc5-be52-4aaa-8a09-5c505acf3cfb

  <p>Collect the windows you already have open into named tabs and readable grids.<br>With optional hooks, see which Codex, Claude Code, or Gemini CLI session is waiting for you.</p>

  <a href="https://github.com/poikilometis/WindowDock/releases/latest"><img src="https://img.shields.io/badge/Download-Windows%20x64%20%C2%B7%20portable%20ZIP-0064DC?style=for-the-badge&labelColor=24252A" width="469" height="40" alt="Download WindowDock for Windows x64 (portable ZIP)"></a>

  [![Build](https://github.com/poikilometis/WindowDock/actions/workflows/ci.yml/badge.svg)](https://github.com/poikilometis/WindowDock/actions/workflows/ci.yml)
  [![Delivery](https://github.com/poikilometis/WindowDock/actions/workflows/release.yml/badge.svg)](https://github.com/poikilometis/WindowDock/actions/workflows/release.yml)
  [![Release](https://img.shields.io/github/v/release/poikilometis/WindowDock?color=728e83)](https://github.com/poikilometis/WindowDock/releases)
  [![Windows x64](https://img.shields.io/badge/Windows-x64-64748b?logo=windows)](#requirements)
  [![.NET 10](https://img.shields.io/badge/.NET-10_LTS-512bd4?logo=dotnet)](#build-from-source)
  [![Avalonia](https://img.shields.io/badge/UI-Avalonia-8b5cf6)](#architecture)
  [![Languages](https://img.shields.io/badge/languages-11-578778)](#languages)
  [![MIT](https://img.shields.io/badge/license-MIT-728e83)](LICENSE)

  [Quick start](#quick-start) · [Documentation](#documentation) · [Report a bug](https://github.com/poikilometis/WindowDock/issues/new/choose) · [Follow releases](#follow-windowdock)
</div>

---

WindowDock groups **existing application windows** into a single workspace. Keep several agent sessions visible, enlarge the one you are working with, and move or minimize the group together. Each application continues to run in its own process.

**Native window docking currently supports Windows x64.** The shared core and Avalonia interface are portable; Linux and macOS window backends are [planned](docs/ROADMAP.md).

## Why WindowDock?

- **Collect windows in one action.** Capture rules route matching windows. The rest fill the current tab and its overflow tabs. Right-click **Collect windows** to filter by name, include minimized windows, or inspect the last result.
- **Keep text readable.** Choose a grid, a main window with smaller panels, or a stack with an optional pinned panel. Split individual areas to build and save a custom layout.
- **Focus without losing context.** Double-click a panel header to enlarge it inside its tab. Return to the grid with one click.
- **Organize freely.** Drag one panel onto another to swap their positions. Moving across tabs fills the first empty position. Rename, search, select several panels, and undo supported actions.
- **Restore groups and projects.** Reconnect running windows. Opt in to reopening projects, resuming saved agent conversations, and opening the Windows Terminal layout when WindowDock starts.
- **Find and capture similar windows.** Search both docked panels and desktop windows with `Ctrl+Alt+K`. Use the executable path or a project folder reported by hooks to narrow capture rules. Exclusions take priority.
- **Open project workspaces.** Preview which windows will reconnect and optionally start missing commands. Link an existing panel to a saved command from its menu.
- **See what needs attention.** The bell shows waiting and failed agent sessions across all tabs. Open the exact panel from the list or enable Windows notifications in **View**.
- **Use multiple displays.** Open tabs in separate windows and bind them to Windows virtual desktops. Each tab remembers its last active panel.
- **Keep difficult windows handy.** Link a fullscreen or incompatible app in its original window and open it from a panel or search result.
- **Stay compact.** A 30-DIP command row and 22-DIP panel headers leave room for your applications. Hover scrolling routes the wheel without deliberately changing keyboard focus, where the target app supports it.

## Quick start

1. Download the Windows x64 portable ZIP from [Releases](https://github.com/poikilometis/WindowDock/releases/latest).
2. Extract **the whole archive** into a folder you can write to, then run `WindowDock.exe`. Keep its runtime, language folders, and other files together.
3. Choose **Add windows** to pick applications, or **Collect windows** to distribute visible desktop windows across tabs.
4. Double-click a panel header to zoom it. Drag the header to change its position or move it to another tab.
5. Open **…** for layouts, appearance, capture rules, projects, integrations, and group restoration.

> [!NOTE]
> **First launch.** `WindowDock.exe` is not code-signed yet, so Microsoft Defender SmartScreen may show “Windows protected your PC”. Choose **More info**, then **Run anyway**. To check the archive before you extract it, compare the output of `Get-FileHash` with the `.sha256` file published beside it.

Closing WindowDock returns the docked windows to the desktop. It does not end their sessions. Back up the `data` folder before upgrading, close WindowDock, then replace the program files without overwriting your data.

### Install with Scoop

```powershell
scoop bucket add poikilometis https://github.com/poikilometis/scoop-bucket
scoop install poikilometis/windowdock
```

[Scoop](https://scoop.sh) adds a Start menu shortcut and the `WindowDock` command, and keeps the `data` folder across updates. Update with `scoop update windowdock`.

### Reset profile data

Open the WindowDock menu (**…**) and choose **Clear profile data**. Select the categories to reset, then choose **Clear and restart**. The app closes gracefully, returns connected windows to the desktop, applies the reset to the active profile, and opens it again.

Use **Window positions and layouts** for the default grid and window geometry, **Startup launches** to stop automatic launches while keeping the saved commands, or **Pending windows** to forget windows waiting to reconnect. The dialog also covers saved window links, projects and shortcuts, capture rules, appearance, preferences, agent data, terminal text snapshots, workspace snapshots, and logs. Select every category for a fresh profile. Project hook files and exported templates are managed from their own locations.

### Uninstall the portable ZIP

Run `.\Uninstall-WindowDock.ps1` from the extracted folder in Windows PowerShell 5.1 or PowerShell 7. The script closes that copy of WindowDock, returns docked windows to the desktop, and removes the packaged files. It keeps the adjacent `data` folder so you can use it again.

For a clean reinstall, run `.\Uninstall-WindowDock.ps1 -RemoveData` to erase that saved workspace. Add `-WhatIf` to preview either operation. The script uses the ZIP's file list, so upgrades may leave older files that came from another archive.

To undo project hook setup, use **… → Agent integrations → Remove setup** for each project before uninstalling. A profile selected with `--data-dir` or `WINDOWDOCK_DATA_DIR` is managed separately. For Scoop installations, use `scoop uninstall windowdock`.

### Requirements

- Windows x64 with a graphical desktop. The current build is exercised on Windows 11; compatibility with individual third-party apps varies.
- The portable distribution includes .NET 10. No separate .NET installation is needed to run that distribution.
- Run WindowDock and the applications you dock at matching privilege levels. Prefer a normal, non-administrator session.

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
| Cancel a drag or close a settings page | `Esc` |
| Zoom panel / return to grid | Double-click its header |
| Select multiple panels | `Ctrl` / `Shift` + click headers |

Edit the default bindings in **View → Global shortcuts**. Windows may reserve a shortcut or another app may have registered it first. The settings list shows unavailable bindings.

</details>

## Day-to-day workflows

| When you want to… | Use this |
| --- | --- |
| Find the agent that needs a reply | Set up its project hooks, then open the bell in the toolbar. Select a session to focus its window, or use `Ctrl + Alt + J` to jump to the next one. Turn on **View → Agent notifications in Windows** for alerts in the background. |
| Reopen a project | Select it in **… → Projects** and review the matches. Keep the running windows and choose whether to start missing commands. Use **Link to project command** in a panel menu to identify an existing window. |
| Catch up on agent events | Open the bell and use **Inbox** for unread events, **History** for past events, or **Live** for current sessions. Events queued while WindowDock was closed appear here after startup. If a click cannot reach the original session, the entry stays unread and offers a way to rebind or restore the window. |
| Reopen one missing window | Open **… → Workspaces → Pending windows**. Select a row to see its latest outcome, choose a candidate or shortcut, or retry that window. |
| Rescue a saved conversation | Use a project with an agent hook and conversation recovery enabled. **Pending windows** reports whether the saved session was confirmed and lets you choose a saved conversation or start a fresh one. |
| Start a task in a separate checkout | Choose **… → Projects → New agent for task**. Pick a Git repository, base branch and saved launcher. WindowDock creates the task branch and worktree and uses the task name for the project and its panel. |
| Save or move a layout | Open **… → Workspaces → Snapshots and templates**. Name a local snapshot, preview its contents, or restore a tab. Export a template to share the layout and rules, then map its local resources on import. |
| Collect only the windows you need | Right-click **Collect windows → Collect with filters**. Filter by title or application, limit the list to terminals, or include minimized windows. **Last collection results** shows each outcome. |
| Capture one window from another app | Press `Ctrl + Alt + W` with that app active. Choose a tab and send the window to its first free slot. Capture rules can embed terminal windows and keep browsers or editors as linked external windows. |
| Work on a smaller screen | Choose **Layout → Adaptive grid**. It switches to a stack when the tiles would exceed the available height. Use a panel’s **Pin beside the stack** action to keep a second window visible when there is room. |
| Move the group to another screen | Choose **View → Move WindowDock to display**. WindowDock remembers its placement for each display setup. |
| Put the windows back on the desktop | Choose **… → Return all windows and pause capture**. The returned applications keep running. |

Agent status comes from configured hooks. Sessions in a shared Windows Terminal window appear separately. Assign each session a uniquely named terminal tab and, if needed, a pane in **Agent integrations → Sessions**. The bell and `Ctrl+Alt+J` use that assignment.

### Arrange tabs and displays

- In a panel's **… → Split area** menu, add an area to the right or below. Add a window to the new area or drag another panel into it. Drag the dividers to size the areas. Select **Layout → Custom layout** to return to the saved splits after using another layout.
- Right-click a WindowDock tab and choose **Open tab on display**. Its separate window retains live input and can stay open while the main window is minimized. A bound display that disconnects makes the tab available in the main window again.
- **… → View → Display profiles** shows the layout for each detected set of monitors. Name the laptop and dock profiles independently. Each remembers its tab placement, panel order and layout proportions. After a monitor reconnects, its assigned tabs return to the saved displays.
- To bind a tab to a virtual desktop, open WindowDock on that desktop and select **Bind to this virtual desktop** from the same menu. Use Windows Task View to switch desktops.
- To place linked windows on the desktop, right-click their tab and choose **Layout → Arrange linked windows on display**. The tab's tile positions are projected onto the display's usable area. WindowDock reports windows that could not be moved or sized.

### Git worktrees

Install Git and make it available on your PATH. WindowDock shows the repository and branch for a window when a project command or an agent hook supplies its working folder. Open `Ctrl+Alt+K` to filter by the detected worktree.

In **Manage projects → Edit project → Edit command**, choose a Git worktree to set the starting folder. The **Program** field also accepts the absolute path to a Windows `.lnk` launcher. For a shortcut, keep its arguments and environment in the shortcut or its target. WindowDock uses the chosen folder as **Start in** on a temporary launch copy. A launcher that changes its own working directory can still select a different folder.

A task completion in the inbox can open **Review changes**. The review includes staged, unstaged, committed-since-start and untracked changes in the task worktree. It can open a file comparison in VS Code. Agents sharing one worktree see the same working-copy changes. Link a GitHub or Linear issue in the task or command editor. GitHub PR and Actions checks are available from the review through an authenticated GitHub CLI.

### Customize colors and keep work running

- Open **… → View → Color and opacity** to style every window, the toolbar, or the tabs. Choose a solid color, a static gradient, or a flowing gradient. You can override the defaults in a panel's menu or by right-clicking a tab. Panel styles also include a title text color. The body opacity slider works with compatible docked windows.
- Choose **… → Prevent sleep** to keep Windows awake while WindowDock is open, while any docked window remains, or while a connected agent reports that it is working through its hooks. Windows can still turn off the display.

## Languages

The interface follows your **OS display language at startup**. Unsupported languages fall back to English. Number and date formats continue to follow your regional preferences. Existing tab names, panel aliases, and project names are your data and are not translated.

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

For testing or a different display language, launch `WindowDock.exe --language de`, or set `WINDOWDOCK_LANGUAGE=de` before starting it. Restart WindowDock to apply a language change. See [translation instructions](docs/LOCALIZATION.md) to contribute corrections.

## Versioning

New features advance the minor version and compatible fixes advance the patch version. Optional beta and RC suffixes identify test releases. See the [changelog](docs/CHANGELOG.md) for release changes and the [versioning policy](docs/VERSIONING.md) for compatibility.

## Agent integrations

WindowDock has project-scoped adapters for **Claude Code, Codex, Gemini CLI, GitHub Copilot CLI, Qwen Code, and OpenCode v2**. From **… → Agent integrations**, choose a project folder and agents, preview the changes, then set them up. Existing hooks are preserved and owned changes are backed up. Restart the agent after setup.

**Codex hooks require review and approval through `/hooks`.** You can enable automatic hook setup for a saved project command. WindowDock then applies it immediately before starting that command.

Hooks retain status and routing metadata. With **Remember agent conversations for recovery** enabled, WindowDock also retains supported session identifiers and working folders. See [integration and recovery settings](docs/AGENT-INTEGRATIONS.md).

**… → Agent services** connects to GitHub Copilot cloud agent and Claude Managed Agents, generates a project summary with local Ollama, and exposes read-only workspace context through a local MCP server. See [service setup and permissions](docs/AGENT-INTEGRATIONS.md#agent-services).

## Builds and releases

Pushes and pull requests run CI across the shared core on Windows, Linux, and macOS, plus Windows native and localization checks. A matching version tag builds and publishes portable/source ZIPs with SHA-256 checksums and GitHub provenance attestations. See [publishing and delivery](docs/PUBLISHING.md).

WindowDock checks GitHub for new stable Windows x64 releases. Use **Update** in the toolbar to check on demand. The update card links to the changelog and returns after 24 hours or the next launch if dismissed. Installing verifies the ZIP checksum, restarts WindowDock in the same folder, and opens **What's new** in a new tab. Your saved groups and settings stay with the existing profile.

### Follow WindowDock

Use **Watch → Custom → Releases** on GitHub to get notified when a new version ships. Read the [latest release notes](https://github.com/poikilometis/WindowDock/releases/latest) for the features in the current download.

Tell us how you organize your terminals and apps in [Discussions](https://github.com/poikilometis/WindowDock/discussions). If an app is difficult to dock, include its name, your Windows version, and the layout you tried.

## Build from source

Install the [.NET 10 SDK](https://dotnet.microsoft.com/download/dotnet/10.0), Git, and PowerShell. Package versions are centralized in `Directory.Packages.props`; `global.json` selects the .NET 10 SDK family.

```powershell
git clone https://github.com/poikilometis/WindowDock.git
cd WindowDock
.\build.ps1 -Test
```

To build a portable Windows distribution using the installed official .NET 10 runtime:

```powershell
.\build.ps1 -Publish -BundleInstalledRuntime -Test
```

Output: `dist/WindowDock/`. ZIP the **entire folder**, including hidden `.runtime`, when distributing it. The package includes its licenses and third-party notices. For a standard self-contained .NET publish, omit `-BundleInstalledRuntime`; restoring the runtime pack requires network access.

<details>
<summary><strong>Direct build and isolated test commands</strong></summary>

```powershell
dotnet restore WindowDock.sln
dotnet build WindowDock.sln -c Release --no-restore
dotnet run --project tests/WindowDock.Tests -c Release --no-build --no-restore
.\src\WindowDock.Desktop\bin\Release\net10.0\WindowDock.exe --self-test
```

The core suite covers layouts, persistence, group restore, rules, hooks, IPC, and localization. The Windows desktop suite creates its own disposable fixture applications and isolated profile. Reports and screenshots go to `artifacts/`. Use an interactive Windows desktop for native tests.

For manual UI testing without your regular workspace:

```powershell
.\src\WindowDock.Desktop\bin\Release\net10.0\WindowDock.exe --data-dir .\artifacts\manual-profile --language en
```

</details>

## Architecture

| Project | Responsibility |
| --- | --- |
| `WindowDock.Core` | Workspace model, layouts, rules, persistence, project launch, agent routing, translations |
| `WindowDock.Platform.Windows` | Win32 window ownership, placement, clipping, focus, hover scroll, global shortcuts, recovery |
| `WindowDock.Desktop` | Avalonia shell, panels, dialogs, themes, backgrounds, native integration tests |
| `WindowDock.Tests` | Dependency-free executable test suite for the shared core |

The current stack is **.NET 10 LTS, C# 14, and Avalonia 12.1.6**. This codebase uses neither Windows Forms nor .NET Framework.

## Limits and recovery

Some elevated, protected, fullscreen, and GPU-rendered apps work best in their original windows. Choose **Link without docking** when adding one, or switch an existing panel to that mode. Normal window ownership lets the original app handle its menus, IME, popups and input. Windows permissions still govern access.

Group restoration reconnects running windows and returns them to their saved slots. To reopen a custom terminal or other application after a reboot, assign its original Windows shortcut from the panel menu or **Workspaces → Pending windows**. Projects can also reopen their configured commands and resume agent conversations. Use **Restore terminal workspace** to enable Windows Terminal's tab and pane layout persistence. **Save terminal history** preserves the available scrollback as a local text snapshot, which opens in WindowDock from the panel or **Pending windows**. Automatic snapshots can be enabled per panel.

Normal shutdown restores native window state. A local recovery journal and guardian process attempt restoration after an unexpected exit. Keep the application folder and `data` available during recovery.

## Data and privacy

Settings, saved groups, backups, and recovery journals are stored locally in `data/` beside the portable app. `--data-dir <folder>` or `WINDOWDOCK_DATA_DIR` selects a separate profile. Local agent communication uses named pipes; a Windows message route is also supported. WindowDock includes no telemetry or cloud account requirement.

Project commands, environment variables, session identifiers, and saved terminal text can contain private information. Keep `data/` and agent configuration local. Terminal snapshots are stored under `data/terminal-history/`. See [security reporting](SECURITY.md).

## Documentation

[Agent integrations](docs/AGENT-INTEGRATIONS.md) · [Translations](docs/LOCALIZATION.md) · [Performance notes](OPTIMIZATION.md) · [Roadmap](docs/ROADMAP.md) · [Versioning](docs/VERSIONING.md) · [Changelog](docs/CHANGELOG.md) · [Contributing](CONTRIBUTING.md)

## Contributing

Bug reports, compatibility findings, translations, and focused pull requests are welcome. Start with [CONTRIBUTING.md](CONTRIBUTING.md) for the development workflow, native-window testing expectations, and how to keep private workspace data out of a contribution.

## License

WindowDock is available under the [MIT License](LICENSE). Bundled dependencies retain their own licenses; packaged builds include `THIRD-PARTY-NOTICES.txt` and the official .NET runtime notices.
