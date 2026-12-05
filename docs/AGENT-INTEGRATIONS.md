# Agent integrations

WindowDock observes lifecycle events from Claude Code, Codex, Gemini CLI, GitHub Copilot CLI, Qwen Code, and OpenCode v2. These events drive states such as Working, Needs input, Done, and Error.

## Set up an existing agent workspace

1. On Windows, open **… → Agent integrations**. On Linux and macOS, open **Projects → Agent integrations**. Choose the folder in which the agent runs.
2. Select the installed agents. The Linux and macOS editor configures one adapter at a time. Use **Preview** to inspect the generated callbacks.
3. Choose **Set up**, then restart the agent in that project.
4. Complete the agent's own hook review and trust checks. For Codex, review and approve through `/hooks`.

| Adapter | Project-scoped configuration |
| --- | --- |
| Claude Code | `.claude/settings.local.json` |
| Codex | `.codex/hooks.json` |
| Gemini CLI | `.gemini/settings.json` |
| GitHub Copilot CLI | `.github/hooks/windowdock.json` |
| Qwen Code | `.qwen/settings.json` |
| OpenCode v2 | `.opencode/plugins/windowdock/index.ts` |

Generated callbacks use the current WindowDock executable, `WindowDock.integration.json` beside it and the data profile selected during setup. OpenCode v2 loads a server-side event plugin. The other adapters use Windows PowerShell on Windows and POSIX `sh` on Linux and macOS. Compatibility follows the advertised hook protocol. Previously installed version-gated callbacks from private builds still use the separate Windows file counter. Keep the executable at the configured location or run setup again after moving it. Include the agent version when reporting compatibility issues.

Run Copilot CLI with repository hooks allowed and Qwen Code with hooks enabled. For OpenCode, restart the server that loads the plugin, then open a session in the configured folder. A shared server can report events for more than one attached OpenCode client. Bind a known terminal panel in **Sessions** or use the session link if OpenCode Desktop registered its URI handler. [Copilot CLI hooks](https://docs.github.com/en/copilot/how-tos/copilot-cli/customize-copilot/use-hooks) · [Qwen Code hooks](https://qwenlm.github.io/qwen-code-docs/en/users/features/hooks/) · [OpenCode v2 plugin loading](https://opencode.ai/docs/build/plugins/#load)

Setup merges WindowDock-owned entries, preserves unrelated hooks, and creates private backups and an integration journal under the project's `.windowdock/` folder. Repeating setup is idempotent. **Remove setup** removes owned callbacks and restores eligible original files without silently overwriting subsequent user edits. Paths outside the selected project and symlink/junction paths are rejected. Do not commit these backups.

Setup never changes an agent's trust decisions, approval policy, or permissions.

### Check delivery on Windows

In **Agent integrations → Test integration**, select the agent and, optionally, the expected window. **Copy command and close** copies a PowerShell command to run in the target terminal. WindowDock runs the installed callback with a test event, reports whether it arrived, and identifies the matched window. With Windows notifications enabled, click its test notification to verify where it leads.

Use **Wait for agent event** while the agent is running to test the provider's own hook execution and the session's configured tab or pane. The callback test runs with the selected terminal's environment. The agent event test also exercises the provider's trust and configuration.

### Check delivery on Linux and macOS

Launch the agent in the configured folder and link its visible terminal to the active WindowDock workspace. Trigger a normal provider event, such as a completed turn, and open **Agent activity** to check the inbox and focus the matched window. Restart the provider after changing hooks. WindowDock uses the associated launch ID, session metadata, or unambiguous process ancestry to route the event.

Set `WINDOWDOCK_DATA_DIR` to the same absolute directory as the WindowDock profile when running from a terminal with a different default profile. Hooks generated for that profile already carry its path. Unix uses an account-private local socket and checks the peer's effective user ID. Restart setup after moving the executable or changing the profile path.

## Opening a saved project

On Linux and macOS, use **Projects → New project** to add commands. **Launch** starts the selected command. **Restore** uses the command's configured resume arguments. Select a provider in the command editor to install its hook in the working folder before launch. The program and working folder support `~` and environment-variable paths. Arguments use POSIX quotes and backslash escapes. Use an explicit shell command for pipelines or substitutions, and an installed terminal launcher to open a new interactive terminal window.

### Windows project controls

A WindowDock project is a saved set of launch commands. Open **… → Projects → Manage projects**, add a project, and configure its commands. For each command you can choose the program, arguments, working folder, title pattern, environment variables, and an optional automatic hook adapter.

Select a project from **… → Projects** to preview its commands. WindowDock reuses linked panels and windows with a unique configured match. Enable **Start missing commands** to start roles without a running window. When automatic hook setup is enabled, WindowDock configures the selected adapter in that command's working folder immediately before starting it.

To link a running window manually, select **Link to project command** in the panel menu. A command can also match a running application by process name and title. Known project folders disambiguate matching titles when the hook reports the folder.

Direct program launches receive `WINDOWDOCK_AGENT_ID` and `WINDOWDOCK_EXE`. The literal `{agentId}` in arguments and title patterns is replaced with that launch's ID. An explicit title pattern can help match a window when a terminal delegates creation to an existing terminal process. Compound commands require an explicit shell. Windows `.lnk` launchers use their own arguments and environment. Choose a Git worktree in the command editor to set the starting folder and use an exact startup title when a shortcut delegates to another process.

### Resume after a reboot

1. Turn on **Remember agent conversations for recovery** in **Agent integrations**. Run the agent with its hooks enabled so WindowDock sees its session ID and working folder.
2. Link the panel to its project command. In the project, enable **Reopen this project at startup** to reconnect existing windows and start missing commands the next time WindowDock opens. When opening a project manually with custom resume arguments, select **Start missing commands** and **Use configured resume arguments**. The second option appears when a command has saved resume arguments and defaults to off.
3. For a direct CLI command with empty base arguments, WindowDock supplies the provider's resume arguments when it has one matching saved conversation. Choose the saved session in the command editor when more than one conversation matches. For your own terminal or sandbox launcher, preserve its working folder and environment and put `{sessionId}` where the launcher expects the provider's session ID.
4. Open **Workspaces → Pending windows** to see whether the saved conversation was confirmed. WindowDock waits for an agent event with the expected provider, session ID, and working folder from the new launch. A different session or a missing callback leaves the conversation unconfirmed. Select a saved conversation to retry, or choose **Start a new conversation** to use the ordinary launch arguments.

The agent loads the conversation from its own storage. For verified OpenCode v2 recovery with a private server, set the program to `opencode`, arguments to `--standalone` and resume arguments to `--standalone --session {sessionId}`. Keep the same OpenCode client, server configuration and session store you originally used. [OpenCode CLI flags](https://opencode.ai/docs/cli/commands/)

To reopen windows from a custom launcher, including an administrator or sandbox terminal, open the panel menu's **Launch shortcut** or select the window in **Workspaces → Pending windows** and choose **Check shortcut…**. Enter the original Windows `.lnk` path and leave **Restore on startup** enabled. The shortcut applies to windows of that application across tabs. If it opens a different terminal host, enter its exact startup window title. **Restore all** reconnects running windows and tries configured launchers for missing windows. Use **Choose open window** to assign a saved position when several windows look alike.

A shortcut uses its own startup arguments and environment. To reopen a specific conversation, configure its resume command under **Projects**.

### Navigate and restore Windows Terminal

- Give terminal tabs unique, stable titles. In **Agent integrations → Sessions**, assign a session to its containing WindowDock panel and select **Choose terminal tab and pane**. Pane numbers use the current spatial order. Set the number to zero to open the tab. Update a binding if you rename its tab or rearrange its panes. The bell and `Ctrl+Alt+J` use that binding.
- **… → Restore terminal workspace** can enable Windows Terminal's `firstWindowPreference: persistedWindowLayout` in the selected settings file and keep a backup. With reopening enabled, WindowDock can use the configured terminal alias during startup or when you retry an ordinary Windows Terminal entry from **Pending windows**. Entries with a custom shortcut or project use their assigned launcher. Windows Terminal restores its window, tab, and pane structure. [Windows Terminal startup settings](https://learn.microsoft.com/windows/terminal/customize-settings/startup)
- **Save terminal history** on a panel takes a bounded text snapshot from the classic console buffer or the active Windows Terminal pane. Automatic snapshots update approximately every three minutes when enabled for that panel. Open the last snapshot from the panel or its entry in **Workspaces → Pending windows**. Snapshots are readable in WindowDock after a restart and reflect the text that was available at capture time.

## Routing and privacy

On Windows, the bell opens an activity card below the header. **Inbox** shows unread requests, errors, and completions across projects. **History** retains the latest 250 entries for up to 30 days in the local profile's `agent-inbox.json`. Mark entries read or snooze them for 15 minutes. **Live** shows the current sessions. Select an entry to focus its panel. Enable **Agent notifications in Windows** in the integrations dialog or under **View** for alerts about waiting or failed sessions. **Also notify on completion** adds alerts when an agent finishes a turn. Click a Windows notification to open the session's window and assigned terminal pane. An outline highlights the destination for four seconds. The event stays unread until WindowDock confirms the transition. Use **Rebind** if the pane moved or **Restore window** if the window closed.

Signals are associated using launch identity, persisted session bindings, console handles, or an unambiguous process ancestry match. If WindowDock cannot identify a panel safely, use **Agent integrations → Sessions** to assign it manually. It does not guess when several panels match.

If the running hook cannot reach WindowDock, it saves requests, errors, and completions to `agent-outbox` in the data profile. The queue holds up to 250 entries for seven days. WindowDock imports them as unread during startup without repeating old Windows notifications. Saved Project launches pass the active profile to direct commands. For manually started agents with older hooks, run setup again from the desired profile or set `WINDOWDOCK_DATA_DIR` in the terminal. With Sandboxie, use a profile location accessible from both the hook and WindowDock.

The default hook integration retains status and routing metadata. Conversation recovery adds provider session IDs and the working folder associated with each saved conversation when enabled. Terminal history is a separate Windows panel setting and stores local text in the WindowDock profile. The outbox keeps a session hash, worktree path hash, folder label, provider, status and event time. The callback protocol limits input size and execution time and returns neutral output to the agent.

## Task issues and review

Create a separate checkout with **… → Projects → New agent for task**. Choose an existing Git repository, base branch, task name, and a saved project launcher. The task becomes its own project. If the launcher fails after the worktree is created, reopen the saved task to retry. Select an existing task or command to add its issue link later.

- **GitHub.** Install and authenticate `gh` for issue details, the current branch's pull request and Actions checks. WindowDock reads them on demand. [GitHub CLI authentication](https://cli.github.com/manual/gh_auth_login)
- **Linear.** Link an issue URL and look it up with `WINDOWDOCK_LINEAR_API_KEY` or a key entered for that lookup. WindowDock does not save that key in the profile. [Linear API authentication](https://linear.app/developers/graphql)
- **Review.** Open a completion entry's review action to see changed paths and compare a file in VS Code. The editor action opens a Git patch in Notepad when VS Code is unavailable. WindowDock writes comparison copies to the Windows temporary folder and clears its older copies the next time you open a diff. The counts apply to the entire worktree, including changes from other agents and manual edits. For newly created tasks, the comparison includes commits made since the original checkout.

## Agent services

Open **… → Agent services**. The optional cloud connections list existing sessions. They use credentials from the environment of the running WindowDock process.

| Service | Set up and use |
| --- | --- |
| GitHub Copilot cloud agent | Enter `owner/repository` in **Cloud agents**. Set `WINDOWDOCK_GITHUB_AGENT_TOKEN` with read access to that repository's agent tasks. `GH_TOKEN` and `GITHUB_TOKEN` are also accepted. Review task status and open the task or its pull request. [GitHub agent task API](https://docs.github.com/en/rest/agent-tasks/agent-tasks) |
| Claude Managed Agents | Enable **Claude Managed Agents** in **Cloud agents** and set `ANTHROPIC_API_KEY`. For multi-workspace credentials, `ANTHROPIC_WORKSPACE_ID` selects the workspace. WindowDock reads session metadata and recent status events for up to eight idle or terminated sessions. The session action opens the Claude Console or the session URL returned by the service. [Claude session API](https://platform.claude.com/docs/en/managed-agents/session-operations) |
| Ollama | In **Project summary with Ollama**, choose a workspace or project and an installed local model. Preview the selected agent events and Git filenames, then generate a summary. WindowDock verifies the model before sending the preview to the Ollama API on `127.0.0.1:11434`. Use Ollama 0.18.0 or newer for explicit local inference. Stable releases 0.11.0 through 0.11.11 also work with installed models. [Ollama for Windows](https://docs.ollama.com/windows) · [Ollama 0.18.0](https://github.com/ollama/ollama/releases/tag/v0.18.0) |
| Local MCP | Enable **Local MCP** in Windows **Agent services**, or **Enable read-only MCP** in Linux and macOS **Diagnostics**. Copy the generated VS Code configuration into `.vscode/mcp.json`. The executable runs over stdio and reads the selected profile through a same-user named pipe on Windows or Unix socket on Linux and macOS. `list_workspaces` returns workspace names, layouts and counts. `list_agent_attention` returns agent labels and statuses. Refresh the generated configuration after switching profiles. [VS Code MCP configuration](https://code.visualstudio.com/docs/agents/reference/mcp-configuration) |

## Send status from your own tools

From a command launched by WindowDock, the launch ID is available in the environment. On Windows, use PowerShell.

```powershell
& $env:WINDOWDOCK_EXE --agent-status working --agent-id $env:WINDOWDOCK_AGENT_ID
& $env:WINDOWDOCK_EXE --agent-status waiting --agent-id $env:WINDOWDOCK_AGENT_ID --message 'Review needed'
& $env:WINDOWDOCK_EXE --agent-status done --agent-id $env:WINDOWDOCK_AGENT_ID
```

The Windows portable app also includes a PowerShell helper.

```powershell
.\agent-status.ps1 -Status waiting -AgentId '<launch-id>' -Message 'Review needed'
```

On Linux and macOS, use the same arguments from a POSIX shell.

```sh
"$WINDOWDOCK_EXE" --agent-status working --agent-id "$WINDOWDOCK_AGENT_ID"
"$WINDOWDOCK_EXE" --agent-status waiting --agent-id "$WINDOWDOCK_AGENT_ID" --message 'Review needed'
"$WINDOWDOCK_EXE" --agent-status done --agent-id "$WINDOWDOCK_AGENT_ID"
```

Accepted public status values are `working`, `waiting`, `done`, `error`, and `clear`. An explicit native window handle can be supplied with `--hwnd <decimal-handle>` instead of an agent ID. Keep protocol status tokens in English regardless of the UI language.

| Exit code | Meaning |
| --- | --- |
| `0` | Accepted |
| `2` | Invalid arguments or payload |
| `3` | WindowDock is unreachable for this executable directory and data profile, or the request timed out |
| `4` | Message rejected or not routed |

Use the running WindowDock installation and the same effective account. On Windows, use the same elevation level as the host. `--data-dir` selects the app's storage and IPC channel. Set `WINDOWDOCK_DATA_DIR` to that directory before sending status from a manually started terminal.
