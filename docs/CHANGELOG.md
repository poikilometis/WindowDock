# Changelog

## 0.4.0 — A native Windows build

WindowDock now runs as a native Rust application for Windows x64. It uses Win32 controls, includes all eleven interface languages, and reads your existing profiles.

If you are upgrading from .NET 0.3.0, use the migration command from a separate extraction of the new ZIP. It keeps your executable path, workspace and hooks, and saves the old program files for rollback. [Portable migration guide](https://github.com/poikilometis/WindowDock/blob/v0.4.0/rust/PORTABLE.md#migrate-a-net-portable-installation)

### Working with many windows

- **Keep moving while WindowDock saves.** Profile writes run in the background. Manual saves and shutdown wait for the latest changes. WindowDock can finish an interrupted settings and groups save on the next launch.
- **Navigate a crowded workspace.** Scroll the tab strip, use Home or End to jump across it, or double-click a tab to rename it. Tab scrolling and layout changes reuse native controls. Animated surfaces repaint only where needed.
- **Keep panel sizes stable while scrolling.** A partially visible window keeps its assigned size. WindowDock clips the portion outside the viewport. Hover scrolling keeps focus in the current window and avoids duplicating input already delivered to its target.

### Restore windows and reach agents

- **Retry a saved terminal from Pending windows.** An entry with a saved shortcut or project uses its assigned launcher. The system terminal can reopen its saved layout when terminal recovery is enabled. Display profiles give saved windows priority in their original slots.
- **Reset only the profile data you select.** WindowDock saves the settings you keep before restarting to apply the reset.
- **Follow a notification to the right pane.** Hook callbacks can arrive concurrently and share an inbox write. A notification stays unread until Windows confirms the destination and the selected terminal pane.
- **See each cloud agent status change.** A refresh can report several sessions at once. Each alert opens its own session.
- **Keep Ollama summaries local.** WindowDock verifies the installed model before sending the preview and rejects cloud models.
- **Preserve your files during updates.** WindowDock verifies its target installation and rejects collisions with user-owned files. It can roll back program files if the updated copy cannot start.

## 0.3.0 — Pick up where you left off

WindowDock 0.3.0 helps you return to your work after a reboot, follow up on agents that finished while the app was closed, and switch between a laptop and a multi-monitor setup.

### Agent activity and recovery

- **See what happened while you were away.** The bell opens an inbox grouped by project, with unread events, history, and live sessions. Project hooks queue requests, errors, and completions locally while WindowDock is closed. Click an event to open its window, mark it read, or snooze it for 15 minutes. If the destination is unavailable, the event stays unread and offers a way to rebind the session or restore the window.
- **Check that you reopened the right conversation.** Go to **Workspaces → Pending windows** to review each restore, choose a running match, or retry the original shortcut. With conversation recovery enabled, WindowDock waits for the agent to confirm the saved session ID. If it opens another session or sends no confirmation, you can retry a saved conversation or start a fresh one.
- **Test and connect more agents.** **Agent integrations** can check hook delivery and window matching from the agent's terminal. The dialog now supports **GitHub Copilot CLI**, **Qwen Code**, and **OpenCode v2**, alongside Claude Code, Codex, and Gemini CLI.
- **Connect optional services.** **Agent services** can show GitHub Copilot cloud agent and Claude Managed Agents status with your credentials. Preview the data for a summary with local Ollama, or expose workspace and agent status to an editor through read-only local MCP.

### Tasks in Git

- **Give an agent its own checkout.** Choose **Projects → New agent for task**, then pick a repository, base branch, task name, and launcher. When the task finishes, open its inbox entry to see changed and new files and review the diff in VS Code. Attach a GitHub or Linear issue for context. With an authenticated GitHub CLI, see the branch's pull request and checks in the review dialog.
- **Find the checkout you need.** Panel headers show the repository and branch when the working folder is known. Search can filter by worktree, and a saved project command can start in a worktree you choose.

### Window layouts and displays

- **Capture the window you are using.** Press `Ctrl+Alt+W` and choose a tab. WindowDock uses its first free slot. Set capture rules to dock terminals and keep apps like browsers linked on the desktop. Arrange linked windows on a selected display using the tab's layout.
- **Move between a laptop and a dock.** Name a layout profile for each monitor setup. Each remembers tab assignments, panel order, and proportions. Tabs from a disconnected display return to the main window until that monitor setup is available again.
- **Save and share layouts.** Preview a named snapshot and restore one tab or the full workspace. Export a template and map its folders and displays on another machine.
- **Reset only the settings you choose.** In **Clear profile data**, reset positions, startup launches, pending windows, appearance, or other categories. For example, clear startup launches to stop apps from reopening while keeping the saved commands. WindowDock returns live windows to the desktop before restarting.
- **Switch tabs and resize with fewer redundant moves.** WindowDock applies window positions in batches and skips windows whose bounds have stayed the same. Hover scrolling now also works in separate workspace windows.

### Upgrading from 0.2.3

The portable build is for **Windows x64**. Use **Update** in the toolbar to upgrade an existing installation, including one launched with a custom `--data-dir`. To upgrade manually, close WindowDock, back up your profile, and extract the full archive in place to keep the executable at the path used by installed hooks. Keep the existing `data` folder, or launch with your usual custom `--data-dir`.

If an agent you start manually still uses older hooks with a custom profile, run **Agent integrations → Set up** from that profile or set `WINDOWDOCK_DATA_DIR` in the agent's terminal. For sandboxed agents, choose a profile folder that both the agent's hook and WindowDock can reach. Run setup again if you move the executable.

WindowDock checks the contents of update archives before installation and can recover settings from a valid backup.

[WindowDock user guide](https://github.com/poikilometis/WindowDock#workflows) · [Agent setup and troubleshooting](https://github.com/poikilometis/WindowDock/blob/main/docs/AGENT-INTEGRATIONS.md)

## 0.2.3 — Reopen your work and check agents from the toolbar

- **Reopen the right terminal or app.** Assign the original Windows shortcut to a saved window to reopen it through the same launcher after a restart. This is useful for terminals started through a custom or sandboxed shortcut. Pick an open window manually when several candidates look alike.
- **See which agent needs you from the toolbar.** The bell opens an activity card below the header. Choose a session to jump to its panel, or filter the list to agents that need attention.
- **Remove a portable copy or start fresh.** The Windows ZIP includes an uninstaller. You can keep your workspace profile for a later reinstall or remove it to start with an empty workspace.

## 0.2.2 — Make the workspace yours and stay up to date

- **Style windows and tabs.** Set a solid color, a static gradient, or a flowing gradient for window cards, the toolbar, and tabs. Adjust the toolbar and compatible docked windows' opacity, pick a window title color, or customize individual panels and tabs. The Light Beams theme adds an animated workspace background.
- **Keep Windows awake while work is running.** Choose to prevent automatic sleep while WindowDock runs, while a window is docked, or while a connected agent reports that it is working. Windows can still turn off the display.
- **Go directly to an agent from its notification.** Clicking a Windows notification opens the source window and highlights its card for four seconds. Hook settings show a compact setup result, with the copyable preview available on demand.
- **Install future stable updates in WindowDock.** The toolbar's **Update** button checks GitHub Releases. The update card shows the version, opens the changelog, and offers installation. A dismissed card returns after 24 hours or at the next launch. Installation checks the archive and opens a **What's new** tab after restarting.

## 0.2.1 — Resume your workspace and keep windows in place

- **Pick up after a restart.** Reopen selected projects when WindowDock starts and resume linked Codex, Claude Code, and Gemini CLI conversations by ID. Restore Windows Terminal's saved tab and pane layout and keep optional text snapshots of terminal output.
- **Jump to the right agent.** Bind a session to a Windows Terminal tab and pane. The bell and `Ctrl+Alt+J` use that binding. Notification switches and setup feedback are now in the integration dialog.
- **Work across displays.** Open tabs in separate windows on different monitors or bind them to Windows virtual desktops.
- **Find and add windows from one search.** `Ctrl+Alt+K` searches docked panels and desktop windows. Capture rules can use executable paths and project folders reported by hooks.
- **Keep your layout in place.** Split and resize individual areas. Moving a window across tabs fills the first empty slot. Dropping one window onto another swaps the two positions.
- **Keep difficult apps within reach.** Link an app to a panel while it runs in its original window.
- **Scroll and resize terminals more reliably.** Inactive classic consoles can receive wheel input on hover, including in supported terminal UIs. Restored windows appear without a click, and scrollbars repaint after a resize.

## 0.2.0 — Agent activity and workspace controls

When several agents are running in separate terminals, you can now see who needs a reply and jump straight to their window. WindowDock also remembers where you were working when you switch tabs, so you can pick up from the same panel.

- **See which agent needs you.** The bell shows waiting sessions and errors across tabs, with an elapsed time for each session. Open an entry to focus its window, or press `Ctrl+Alt+J` to go to the next agent that needs attention. Enable Windows notifications from **View** if you want alerts while WindowDock is in the background.
- **Get back to the right window faster.** Each tab remembers its last active panel. Use `Ctrl+Alt+B` for the previous window and `Ctrl+Alt+Space` to bring the group forward or minimize it. Edit the bindings under **View → Global shortcuts**.
- **Reopen a project and keep its running sessions.** The preview shows which windows can be reused and which commands are missing. Review the matches, then choose whether to start the missing commands. Link an existing panel to a command from its menu. Commands can also use optional resume arguments supplied by their application.
- **Choose which windows to collect.** Right-click **Collect windows** for a preview, text and terminal filters, and the option to include minimized windows. Review the last result to see where each window went or why it was skipped. Create a capture rule or exclusion directly from a panel.
- **Keep windows readable when space is tight.** The adaptive grid switches to a stack when tiles would exceed the available height. Pin one window beside the stack when there is room. WindowDock remembers its placement for each display setup, and saved panels keep their positions when they reconnect in a different order.

The new controls are available in all eleven interface languages. Use **Return all windows and pause capture** any time you want to put your applications back on the desktop while their processes keep running.

### Upgrade from 0.1.0

Close WindowDock and back up the `data` folder. Extract the whole Windows archive, then replace the program files in your current WindowDock folder and keep `data` in place. Using the same executable path keeps your configured agent callbacks pointed at WindowDock.

## 0.1.0 — Initial public version

WindowDock's public release history starts at 0.1.0. The earlier 2.x/3.x numbers belonged to private development builds; existing workspace data and integrations remain compatible.

- Group existing Windows applications in named tabs, with automatic overflow and configurable limits of 1–25 windows per tab.
- Arrange panels in a grid, with a main window on the left, or with two main windows on top. Resize, zoom, reorder, select, move across tabs, search, and undo supported actions.
- Restore groups of running windows and manage ambiguous matches explicitly.
- Capture new windows using application/title rules and priority exclusions.
- Launch saved projects and configure project-scoped Claude Code, Codex, and Gemini CLI status hooks.
- Preview Graphite, Light, Frosted glass, and Clear glass themes; choose a color, image, GIF, or transparent background for a tab.
- Select the interface language from the OS display locale, with eleven complete catalogs and English fallback.
- Use the .NET 10 LTS / C# 14 / Avalonia interface with a compact command row and independent native application processes.
- Include optimized placement, background decoding, autosaving, local IPC, and native recovery.
- Separate hook-protocol compatibility from the public release number. Preserve already installed callbacks through a monotonic Windows file counter.
- Add `--version` and display the public version in Help.
- Provide MIT-licensed source, English documentation, contribution guidance, issue forms, CI, and portable Windows packaging.

See [versioning](VERSIONING.md), [performance notes](../OPTIMIZATION.md), and the [roadmap](ROADMAP.md).
