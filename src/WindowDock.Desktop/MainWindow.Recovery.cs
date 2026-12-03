using Avalonia.Controls;
using Avalonia.Threading;

namespace WindowDock;

internal enum AgentActivation { Exact, WindowOnly, Unavailable }

internal sealed partial class MainWindow
{
    private readonly HashSet<string> historyCaptures = [];
    private readonly NotificationHighlight notificationHighlight = new();
    private long nextHistoryCapture = Environment.TickCount64 + 180_000;
    private bool savingHistories;
    private readonly CancellationTokenSource recoveryLifetime = new();
    private bool restoringWork;

    internal bool RestoringWork => restoringWork;
    internal NotificationHighlight TestNotificationHighlight => notificationHighlight;

    internal async Task RestoreWorkAsync(bool startup, Action<string>? report = null, SavedPanel? only = null)
    {
        if (closing || !OperatingSystem.IsWindows() || !Session.Backend.Available) return;
        void Report(string message) { if (report is null) SetStatus(message); else report(message); }
        if (restoringWork)
        {
            Report(L10n.Get("Recovery.RestoringWindows"));
            return;
        }
        restoringWork = true;
        var cancellation = recoveryLifetime.Token;
        var requested = Session.Pending.Where(saved => only is null || saved.Id == only.Id).Select(saved => saved.Id).ToHashSet();
        IReadOnlySet<string>? scope = only is null ? null : requested;
        if (only is not null && requested.Count == 0) { restoringWork = false; return; }
        SavedPanel[] Roles() => Session.Pending.Where(saved => scope?.Contains(saved.Id) ?? true).ToArray();
        try
        {
            if (!startup) Report(L10n.Get("Recovery.RestoringWindows"));
            string? problem = null;
            var restoreGroups = !startup || Session.Config.RestoreGroups;
            if (restoreGroups) Session.Poll(forceRestore: true, restoreOnly: scope);
            var terminalRoles = Roles().Where(saved => saved.ClassName == Native.TerminalWindowClass &&
                Session.ShortcutFor(saved) is null && !Session.HasProjectCommand(saved)).ToArray();
            if (Session.Config.ReopenTerminal &&
                (restoreGroups && terminalRoles.Length > 0 || startup && Session.Config.RecoveryShortcuts.Count == 0) &&
                !Session.Panels.Any(panel => panel.Record.ClassName == Native.TerminalWindowClass) &&
                !Session.DesktopWindows().Any(window => window.ClassName == Native.TerminalWindowClass))
            {
                try
                {
                    foreach (var saved in terminalRoles) Session.RecordRecovery(saved, RecoveryState.TerminalStarting, "Windows Terminal");
                    WindowsTerminalLayout.Reopen();
                    var deadline = Environment.TickCount64 + 4_000;
                    while (Environment.TickCount64 < deadline && !Session.DesktopWindows().Any(window => window.ClassName == Native.TerminalWindowClass))
                        await Task.Delay(250, cancellation);
                    if (restoreGroups) Session.Poll(forceRestore: true, restoreOnly: scope);
                    foreach (var saved in terminalRoles.Where(Session.Pending.Contains))
                        Session.RecordRecovery(saved, RecoveryState.TerminalTimedOut, "Windows Terminal");
                }
                catch (Exception exception) when (exception is IOException or InvalidOperationException or System.ComponentModel.Win32Exception)
                {
                    problem = exception.Message;
                    foreach (var saved in terminalRoles.Where(Session.Pending.Contains))
                        Session.RecordRecovery(saved, RecoveryState.TerminalFailed, "Windows Terminal", error: exception.Message);
                }
            }

            foreach (var profile in Session.Config.Projects.ToArray())
            {
                var roles = Roles().Where(saved => saved.ProjectId == profile.Id && !string.IsNullOrEmpty(saved.CommandId)).ToArray();
                if (startup && !profile.RestoreOnStartup)
                {
                    foreach (var saved in roles.Where(Session.HasProjectCommand))
                        Session.RecordRecovery(saved, RecoveryState.ProjectManual, Session.RecoveryLauncher(saved));
                    continue;
                }
                var commands = roles
                    .Select(saved => saved.CommandId!).ToHashSet();
                if (!startup && commands.Count == 0) continue;
                var result = Session.OpenProject(profile, startMissing: true, useResumeArguments: true, selectWorkspace: false,
                    retryUnmatched: only is not null, commands: startup ? null : commands);
                foreach (var role in result)
                    if (role.Saved is { } saved && !Session.IsConversationRecovery(saved))
                    {
                        var state = role.State switch
                        {
                            ProjectRoleState.Open => Session.Pending.Contains(saved) ? RecoveryState.Ambiguous : RecoveryState.LiveAttached,
                            ProjectRoleState.Starting => RecoveryState.ProjectStarting,
                            ProjectRoleState.Ambiguous => role.CandidateCount > 0 ? RecoveryState.Ambiguous : RecoveryState.ProjectTimedOut,
                            ProjectRoleState.Failed => RecoveryState.ProjectFailed,
                            _ => RecoveryState.NoMatch
                        };
                        Session.RecordRecovery(saved, state, Session.RecoveryLauncher(saved), role.CandidateCount, role.Error);
                    }
                if (result.FirstOrDefault(role => role.State == ProjectRoleState.Failed || role.Error.Length > 0) is { } failed)
                    problem ??= L10n.Format("Recovery.ProjectFailed", profile.Name, failed.Error);
            }
            if (restoreGroups && Session.Config.RecoveryShortcuts.Count > 0)
            {
                var shortcutProblem = await Session.RecoverShortcutsAsync(startup,
                    path => Task.Run(() => OperatingSystem.IsWindows()
                        ? WindowsTerminalLayout.OpenShortcut(path) : throw new PlatformNotSupportedException(), cancellation), cancellation,
                        restoreOnly: scope);
                problem ??= shortcutProblem;
            }
            if (!startup)
                while (Session.IsLaunchingSavedRole(requested))
                {
                    await Task.Delay(250, cancellation);
                    Session.Poll(forceRestore: true, restoreOnly: scope);
                }
            var restored = Session.Panels.Count(panel => requested.Contains(panel.Id));
            var remaining = Roles().Length;
            if (!startup || restored > 0 || problem is not null)
            {
                var summary = L10n.Format("Recovery.RestoreSummary", restored, remaining);
                if (problem is not null) summary += " " + problem;
                else if (!startup && remaining > 0) summary += " " + L10n.Get("Recovery.RestorePendingHelp");
                Report(summary);
            }
        }
        catch (OperationCanceledException) when (cancellation.IsCancellationRequested) { }
        finally { restoringWork = false; }
    }

    internal async Task<bool> EditTerminalTargetAsync(RuntimePanel panel, string key, EditorWindow? owner = null)
    {
        if (!OperatingSystem.IsWindows() || panel.Record.ClassName != Native.TerminalWindowClass) return false;
        var tabs = await TerminalAccess.TabsAsync(panel.Record);
        var current = panel.TerminalTargets.FirstOrDefault(target => target.Key == key);
        var dialog = new TerminalTargetWindow(key, tabs, current);
        if (!await ShowEditorAsync(dialog, owner) || dialog.Result is not { } target) return false;
        Session.SaveTerminalTarget(panel, target);
        return true;
    }

    private async Task<AgentActivation> ActivateAgentAsync(RuntimePanel panel, string key, bool fromNotification = false)
    {
        ActivatePanel(panel);
        await Dispatcher.UIThread.InvokeAsync(() => { }, DispatcherPriority.Background);
        if (closing || !Session.Panels.Contains(panel) || !Session.Backend.IsAlive(panel.Record) ||
            (workspaceWindows.TryGetValue(panel.WorkspaceId, out var view)
                ? !OperatingSystem.IsWindows() || !VirtualDesktops.OnCurrent(view.Handle) : Session.SelectedWorkspace != panel.WorkspaceId))
            return AgentActivation.Unavailable;

        if (OperatingSystem.IsWindows())
        {
            var deadline = Environment.TickCount64 + 500;
            while (!HasAgentFocus(panel.Record) && !closing && Environment.TickCount64 < deadline)
                await Task.Delay(30);
            if (closing || !HasAgentFocus(panel.Record)) return AgentActivation.Unavailable;
            if (panel.Record.ClassName == Native.TerminalWindowClass)
            {
                try
                {
                    if (panel.TerminalTargets.FirstOrDefault(target => target.Key == key) is { } target)
                        await TerminalAccess.FocusAsync(panel.Record, target);
                    else if (!await TerminalAccess.SinglePaneAsync(panel.Record))
                        return AgentActivation.WindowOnly;
                }
                catch (Exception exception) when (exception is IOException or InvalidOperationException or TimeoutException or
                    System.ComponentModel.Win32Exception or UnauthorizedAccessException)
                {
                    return AgentActivation.WindowOnly;
                }
                if (closing || !HasAgentFocus(panel.Record)) return AgentActivation.Unavailable;
            }
        }
        if (fromNotification)
        {
            var card = Session.SelectedWorkspace == panel.WorkspaceId ? cards.GetValueOrDefault(panel.Id) : null;
            if (workspaceWindows.TryGetValue(panel.WorkspaceId, out var presented))
                card = OperatingSystem.IsWindows() && VirtualDesktops.OnCurrent(presented.Handle) ? presented.CardFor(panel) : null;
            if (card is { IsEffectivelyVisible: true }) card.ShowNotificationHighlight(notificationHighlight);
            else notificationHighlight.Stop();
        }
        return AgentActivation.Exact;
    }

    [System.Runtime.Versioning.SupportedOSPlatform("windows")]
    private static bool HasAgentFocus(WindowRecord window)
    {
        var foreground = Native.GetForegroundWindow();
        if (foreground == window.Hwnd) return true;
        if (foreground == 0 || window.Linked) return false;
        var focused = Native.ForegroundFocus();
        return focused == window.Hwnd || focused != 0 && Native.IsChild(window.Hwnd, focused);
    }

    private async Task SaveTerminalHistoryAsync(RuntimePanel panel)
    {
        if (!OperatingSystem.IsWindows() || !TerminalAccess.IsTerminal(panel.Record)) return;
        var id = panel.Id;
        if (!historyCaptures.Add(id)) return;
        try
        {
            await TerminalAccess.SaveHistoryAsync(panel);
            SetStatus(L10n.Get("Recovery.HistorySaved"));
        }
        finally { historyCaptures.Remove(id); }
    }

    private void SetAutomaticHistory(RuntimePanel panel)
    {
        panel.KeepTerminalHistory = !panel.KeepTerminalHistory;
        Session.Save();
        if (panel.KeepTerminalHistory) _ = UserActionAsync(() => SaveTerminalHistoryAsync(panel));
    }

    [System.Runtime.Versioning.SupportedOSPlatform("windows")]
    private void PollTerminalHistory()
    {
        if (savingHistories || Environment.TickCount64 < nextHistoryCapture) return;
        nextHistoryCapture = Environment.TickCount64 + 180_000;
        var terminals = Session.Panels.Where(panel => panel.KeepTerminalHistory && TerminalAccess.IsTerminal(panel.Record)).ToArray();
        if (terminals.Length > 0) _ = SaveHistoryBatchAsync(terminals);
    }

    [System.Runtime.Versioning.SupportedOSPlatform("windows")]
    private async Task SaveHistoryBatchAsync(IEnumerable<RuntimePanel> terminals)
    {
        savingHistories = true;
        try
        {
            foreach (var panel in terminals)
            {
                if (closing) break;
                var id = panel.Id;
                if (!panel.KeepTerminalHistory || !Session.Panels.Contains(panel) || !historyCaptures.Add(id)) continue;
                try { await TerminalAccess.SaveHistoryAsync(panel); }
                catch (Exception exception) when (exception is IOException or InvalidOperationException or TimeoutException or System.ComponentModel.Win32Exception or UnauthorizedAccessException)
                { Store.Log("Terminal history could not be updated for a saved panel."); }
                finally { historyCaptures.Remove(id); }
            }
        }
        finally { savingHistories = false; }
    }

    internal async Task ViewTerminalHistoryAsync(string id, string caption, EditorWindow? owner = null)
    {
        if (!OperatingSystem.IsWindows() || !File.Exists(TerminalAccess.HistoryPath(id))) return;
        var path = TerminalAccess.HistoryPath(id);
        if (new FileInfo(path).Length > 960000) throw new IOException(L10n.Get("Recovery.NoTerminalText"));
        var text = await File.ReadAllTextAsync(path);
        await ShowEditorAsync(new TerminalHistoryWindow(caption, text), owner);
    }
}
