using System.ComponentModel;

namespace WindowDock;

internal readonly record struct ShortcutProcess(int Id, long StartTicks);

internal sealed partial class WorkspaceSession
{
    private ShortcutAttempt? shortcutAttempt;
    private bool recoveringShortcuts;
    private readonly Dictionary<string, (string Path, ShortcutProcess Process)> shortcutProcesses = [];

    internal RecoveryShortcut? ShortcutFor(SavedPanel saved) =>
        Config.RecoveryShortcuts.FirstOrDefault(shortcut => shortcut.Id == saved.RecoveryShortcutId) ??
        Config.RecoveryShortcuts.FirstOrDefault(shortcut => shortcut.Matches(saved.ProcessName, saved.ClassName, saved.ExecutablePath));

    internal void SetRecoveryShortcut(SavedPanel saved, string path, string? title, bool reopen)
    {
        var existing = ShortcutFor(saved);
        var oldPath = existing?.Path;
        if (path.Length == 0)
        {
            if (existing is not null) Config.RecoveryShortcuts.Remove(existing);
        }
        else
        {
            if (!RecoveryShortcut.IsShortcutPath(path) || !File.Exists(path))
                throw new FileNotFoundException(L10n.Get("Recovery.ShortcutUnavailable"));
            var shortcut = existing ?? new RecoveryShortcut
            {
                Id = Guid.NewGuid().ToString("N"), ProcessName = saved.ProcessName,
                ClassName = saved.ClassName, ExecutablePath = saved.ExecutablePath
            };
            shortcut.Path = path;
            shortcut.LaunchTitle = string.IsNullOrWhiteSpace(title) ? null : title.Trim();
            shortcut.ReopenOnStartup = reopen;
            if (existing is null) Config.RecoveryShortcuts.Add(shortcut);
        }
        foreach (var role in Pending.Where(role => role.Id == saved.Id || ShortcutFor(role)?.Path == path ||
            oldPath is not null && recoveryReports.GetValueOrDefault(role.Id)?.Launcher == oldPath))
        {
            recoveryReports.Remove(role.Id);
            if (!string.Equals(path, oldPath, StringComparison.OrdinalIgnoreCase)) shortcutProcesses.Remove(role.Id);
        }
        Save();
        RecoveryChanged?.Invoke();
    }

    internal bool HasProjectCommand(SavedPanel saved) => Config.Projects.Any(project => project.Id == saved.ProjectId &&
        project.Commands.Any(command => command.Id == saved.CommandId && !string.IsNullOrWhiteSpace(command.Executable)));

    internal bool IsRecovering(SavedPanel saved) => shortcutAttempt?.Saved.Id == saved.Id ||
        launches.Any(launch => launch.SavedId == saved.Id);

    private WorkspaceConfig? SavedDestination(SavedPanel saved) =>
        Config.Workspaces.FirstOrDefault(workspace => workspace.Id == saved.WorkspaceId &&
            Panels.Count(panel => panel.WorkspaceId == workspace.Id) < workspace.Capacity);

    internal void AttachSavedWindow(SavedPanel saved, WindowCandidate candidate)
    {
        if (!Pending.Contains(saved)) return;
        var workspace = SavedDestination(saved) ?? throw new InvalidOperationException(L10n.Get("WorkspaceSession.TheSavedPanelSTabIsFull"));
        RuntimePanel panel;
        try { panel = Attach(candidate, workspace, saved); }
        catch (Exception exception) when (IsRecoveryFailure(exception))
        {
            RecordRecovery(saved, RecoveryState.AttachFailed, RecoveryLauncher(saved), error: exception.Message);
            throw;
        }
        ObserveReattachedConversation(saved, panel, RecoveryState.ManualAttached);
        shortcutProcesses.Remove(saved.Id);
    }

    internal async Task<string?> RecoverShortcutsAsync(bool startup, Func<string, Task<ShortcutProcess>> start,
        CancellationToken cancellation, TimeSpan? windowTimeout = null, IReadOnlySet<string>? restoreOnly = null)
    {
        if (recoveringShortcuts || !Backend.Available) return null;
        recoveringShortcuts = true;
        string? problem = null;
        HashSet<string> stalled = [];
        try
        {
            Poll(forceRestore: true, restoreOnly);
            var roles = Config.Workspaces.SelectMany(workspace => Pending
                .Where(saved => saved.WorkspaceId == workspace.Id && (restoreOnly?.Contains(saved.Id) ?? true))
                .OrderBy(saved => saved.Order)).ToArray();
            foreach (var saved in roles)
            {
                cancellation.ThrowIfCancellationRequested();
                if (!Pending.Contains(saved) || SavedDestination(saved) is null || HasProjectCommand(saved) ||
                    ShortcutFor(saved) is not { } shortcut) continue;

                if (startup && !shortcut.ReopenOnStartup)
                {
                    RecordRecovery(saved, RecoveryState.ShortcutManual, shortcut.Path);
                    continue;
                }
                if (stalled.Contains(shortcut.Id))
                {
                    RecordRecovery(saved, RecoveryState.ShortcutBusy, shortcut.Path);
                    continue;
                }
                if (!File.Exists(shortcut.Path))
                {
                    RecordRecovery(saved, RecoveryState.ShortcutUnavailable, shortcut.Path);
                    problem ??= L10n.Get("Recovery.ShortcutUnavailable");
                    continue;
                }

                var desktop = DesktopWindows().Where(candidate => !Panels.Any(panel => panel.Record.Handle == candidate.Handle)).ToArray();
                var existing = desktop.Count(shortcut.MatchesOutput);
                if (existing > 0)
                {
                    // An unmatched live window could already be the requested role.
                    RecordRecovery(saved, RecoveryState.Ambiguous, shortcut.Path, existing);
                    problem ??= L10n.Get("Recovery.AmbiguousShortcutWindow");
                    stalled.Add(shortcut.Id);
                    continue;
                }

                var attempt = new ShortcutAttempt(saved, shortcut, desktop.Select(WindowMatching.Identity).ToHashSet());
                shortcutAttempt = attempt;
                try
                {
                    if (shortcutProcesses.TryGetValue(saved.Id, out var previous) &&
                        string.Equals(shortcut.Path, previous.Path, StringComparison.OrdinalIgnoreCase) && previous.Process.StartTicks != 0 &&
                        WindowMatching.StartTicks(previous.Process.Id) == previous.Process.StartTicks)
                    {
                        RecordRecovery(saved, RecoveryState.ShortcutBusy, shortcut.Path);
                        continue;
                    }
                    RecordRecovery(saved, RecoveryState.ShortcutStarting, shortcut.Path);
                    attempt.Process = await start(shortcut.Path);
                    if (attempt.Process.StartTicks != 0) shortcutProcesses[saved.Id] = (shortcut.Path, attempt.Process);
                    cancellation.ThrowIfCancellationRequested();
                    attempt.Started = true;
                    var deadline = Environment.TickCount64 + (long)(windowTimeout ?? TimeSpan.FromSeconds(20)).TotalMilliseconds;
                    do
                    {
                        Poll(forceRestore: true, restoreOnly);
                        if (!Pending.Contains(saved) || SavedDestination(saved) is null) break;
                        await Task.Delay(200, cancellation);
                    } while (Environment.TickCount64 < deadline);
                    if (Pending.Contains(saved))
                    {
                        var result = attempt.Error is not null ? RecoveryState.AttachFailed :
                            attempt.Matches > 1 ? RecoveryState.Ambiguous : RecoveryState.ShortcutTimedOut;
                        RecordRecovery(saved, result, shortcut.Path, attempt.Matches, attempt.Error);
                        problem ??= attempt.Error ?? L10n.Get(attempt.Matches > 1
                            ? "Recovery.AmbiguousShortcutWindow" : "RecoveryReport.ShortcutTimedOut");
                        stalled.Add(shortcut.Id);
                    }
                }
                catch (Exception exception) when (IsRecoveryFailure(exception))
                {
                    RecordRecovery(saved, RecoveryState.ShortcutFailed, shortcut.Path, error: exception.Message);
                    problem ??= L10n.Format("Recovery.ShortcutFailed", Path.GetFileName(shortcut.Path), exception.Message);
                    stalled.Add(shortcut.Id);
                }
                finally { shortcutAttempt = null; }
            }
        }
        finally { recoveringShortcuts = false; }
        return problem;
    }

    private bool RestoreShortcutWindow(IReadOnlyList<WindowCandidate> candidates)
    {
        if (shortcutAttempt is not { Started: true } attempt || !Pending.Contains(attempt.Saved) ||
            SavedDestination(attempt.Saved) is not { } workspace) return false;
        var outputs = candidates.Where(candidate => attempt.Reserves(candidate) &&
            !Panels.Any(panel => panel.Record.Handle == candidate.Handle)).ToArray();
        if (outputs.Length > 1 && attempt.Process.StartTicks != 0)
        {
            var process = attempt.Process;
            var descendants = outputs.Where(window => (window.ProcessId == process.Id && window.ProcessStartTicks == process.StartTicks) ||
                Backend.ProcessChain(window.ProcessId).Any(parent => parent.Id == process.Id && parent.StartTicks == process.StartTicks)).ToArray();
            if (descendants.Length > 0) outputs = descendants;
        }
        attempt.Matches = outputs.Length;
        if (outputs.Length != 1) return false;
        try
        {
            var panel = Attach(outputs[0], workspace, attempt.Saved, checkpoint: false);
            panel.RecoveryShortcutId = attempt.Shortcut.Id;
            ObserveReattachedConversation(attempt.Saved, panel, RecoveryState.ShortcutAttached, attempt.Shortcut.Path);
            shortcutProcesses.Remove(attempt.Saved.Id);
            shortcutAttempt = null;
            return true;
        }
        catch (Exception exception) when (IsRecoveryFailure(exception))
        {
            attempt.Error = exception.Message;
            return false;
        }
    }

    internal void RestorePendingWindows(IReadOnlySet<string> restoreOnly)
    {
        if (!Backend.Available || restoreOnly.Count == 0) return;
        using var update = BeginUpdate();
        RestoreRunningWindows(DesktopWindows(), restoreOnly);
    }

    private bool RestoreRunningWindows(IReadOnlyList<WindowCandidate> candidates, IReadOnlySet<string>? restoreOnly)
    {
        var roles = Pending.Where(saved => shortcutAttempt?.Saved != saved &&
            !launches.Any(launch => launch.SavedId == saved.Id) && SavedDestination(saved) is not null).OrderBy(saved => saved.Order).ToArray();
        var matches = WindowMatching.RestoreMatches(roles, candidates.Where(candidate =>
            !discardedConversationWindows.Contains(WindowMatching.Identity(candidate)) &&
            !Panels.Any(panel => panel.Record.Handle == candidate.Handle)).ToArray());
        var changed = false;
        foreach (var (saved, candidate, count) in matches)
        {
            if (!(restoreOnly?.Contains(saved.Id) ?? true) || SavedDestination(saved) is not { } workspace) continue;
            if (candidate is null)
            {
                ObserveRunningMatch(saved, count);
                continue;
            }
            try
            {
                var panel = Attach(candidate, workspace, saved, checkpoint: false);
                shortcutProcesses.Remove(saved.Id);
                var previous = recoveryReports.GetValueOrDefault(saved.Id);
                var relaunched = previous?.State is RecoveryState.ShortcutTimedOut or RecoveryState.ShortcutStarting;
                ObserveReattachedConversation(saved, panel, relaunched ? RecoveryState.ShortcutAttached : RecoveryState.LiveAttached,
                    relaunched ? previous?.Launcher : null);
                changed = true;
            }
            catch (Exception exception)
            {
                RecordRecovery(saved, RecoveryState.AttachFailed, RecoveryLauncher(saved), error: exception.Message);
                Store.Log(exception.Message);
            }
        }
        return changed;
    }

    private static bool IsRecoveryFailure(Exception exception) =>
        exception is IOException or UnauthorizedAccessException or Win32Exception or InvalidOperationException;

    private sealed class ShortcutAttempt(SavedPanel saved, RecoveryShortcut shortcut, HashSet<string> previous)
    {
        internal SavedPanel Saved { get; } = saved;
        internal RecoveryShortcut Shortcut { get; } = shortcut;
        internal bool Started { get; set; }
        internal ShortcutProcess Process { get; set; }
        internal int Matches { get; set; }
        internal string? Error { get; set; }
        internal bool Reserves(WindowCandidate candidate) => Shortcut.MatchesOutput(candidate) && !previous.Contains(WindowMatching.Identity(candidate));
    }
}
