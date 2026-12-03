namespace WindowDock;

internal enum RecoveryState
{
    Unchecked, Unavailable, TabFull, NoMatch, Ambiguous, AttachFailed,
    ShortcutUnavailable, ShortcutManual, ShortcutStarting, ShortcutTimedOut, ShortcutFailed, ShortcutBusy,
    ProjectManual, ProjectStarting, ProjectTimedOut, ProjectFailed,
    TerminalStarting, TerminalTimedOut, TerminalFailed,
    LiveAttached, ShortcutAttached, ProjectAttached, ManualAttached,
    ResumeWaiting, ResumeConfirmed, ResumeMismatch, ResumeUnconfirmed, ResumeSelectionNeeded
}

internal sealed record RecoveryReport(SavedPanel Saved, RecoveryState State, string? Launcher = null,
    int Matches = 0, string? Error = null)
{
    internal bool Restored => State is RecoveryState.LiveAttached or RecoveryState.ShortcutAttached or
        RecoveryState.ProjectAttached or RecoveryState.ManualAttached or RecoveryState.ResumeConfirmed;

    internal bool Starting => State is RecoveryState.ShortcutStarting or RecoveryState.ProjectStarting or
        RecoveryState.TerminalStarting or RecoveryState.ResumeWaiting;

    internal bool Conversation => State is RecoveryState.ResumeWaiting or RecoveryState.ResumeConfirmed or RecoveryState.ResumeMismatch or
        RecoveryState.ResumeUnconfirmed or RecoveryState.ResumeSelectionNeeded;

    internal string Status => State == RecoveryState.Ambiguous && Matches > 1
        ? L10n.Format("RecoveryReport.SeveralMatches", Matches)
        : L10n.Get($"RecoveryReport.{State}");
}

internal sealed partial class WorkspaceSession
{
    private readonly Dictionary<string, RecoveryReport> recoveryReports = [];
    internal event Action? RecoveryChanged;

    internal IReadOnlyList<RecoveryReport> RecoveryReportRows()
    {
        var known = Panels.Select(panel => panel.Id).ToHashSet();
        return Pending.OrderBy(saved => saved.Order).Select(DescribeRecovery)
            .Concat(recoveryReports.Values.Where(row => (row.Restored || row.Conversation) && known.Contains(row.Saved.Id)).Reverse()).ToArray();
    }

    internal RecoveryReport DescribeRecovery(SavedPanel saved)
    {
        var last = recoveryReports.GetValueOrDefault(saved.Id);
        var launcher = last?.Launcher ?? RecoveryLauncher(saved);
        if (!Backend.Available) return new(saved, RecoveryState.Unavailable, launcher);
        if (SavedDestination(saved) is null) return new(saved, RecoveryState.TabFull, launcher);
        return last is { Restored: false } && (last.Saved == saved || last.Conversation)
            ? last with { Saved = saved } : new(saved, RecoveryState.Unchecked, launcher);
    }

    internal string? RecoveryLauncher(SavedPanel saved)
    {
        var profile = Config.Projects.FirstOrDefault(project => project.Id == saved.ProjectId);
        var command = profile?.Commands.FirstOrDefault(item => item.Id == saved.CommandId && !string.IsNullOrWhiteSpace(item.Executable));
        return command is null ? ShortcutFor(saved)?.Path : profile!.Name + " · " + command.Name;
    }

    internal bool IsConversationRecovery(SavedPanel saved) => recoveryReports.GetValueOrDefault(saved.Id)?.Conversation == true;

    internal void RecordRecovery(SavedPanel saved, RecoveryState state, string? launcher = null, int matches = 0, string? error = null)
    {
        var report = new RecoveryReport(saved, state, launcher, matches, error);
        if (recoveryReports.TryGetValue(saved.Id, out var previous) && previous == report) return;
        if (recoveryReports.Count >= 1024 && previous is null) recoveryReports.Remove(recoveryReports.Keys.First());
        recoveryReports[saved.Id] = report;
        RecoveryChanged?.Invoke();
    }

    private void ObserveRunningMatch(SavedPanel saved, int matches)
    {
        var previous = recoveryReports.GetValueOrDefault(saved.Id);
        if (previous is null || previous.State is RecoveryState.Unchecked or RecoveryState.NoMatch or
            RecoveryState.Ambiguous or RecoveryState.LiveAttached or RecoveryState.ManualAttached)
            RecordRecovery(saved, matches > 0 ? RecoveryState.Ambiguous : RecoveryState.NoMatch, RecoveryLauncher(saved), matches);
    }

    internal void ForgetPending(SavedPanel saved)
    {
        if (!Pending.Remove(saved)) return;
        recoveryReports.Remove(saved.Id);
        shortcutProcesses.Remove(saved.Id);
        RaiseStructureChanged();
        RequestSave();
        RecoveryChanged?.Invoke();
    }
}
