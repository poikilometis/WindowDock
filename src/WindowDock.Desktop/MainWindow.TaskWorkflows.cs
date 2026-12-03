namespace WindowDock;

internal sealed partial class MainWindow
{
    private readonly Dictionary<(string Folder, string Base), (long ExpiresAt, (int Added, int Modified)? Counts)> taskSummaries = [];
    private readonly HashSet<(string Folder, string Base)> pendingTaskSummaries = [];
    private bool summaryRefreshQueued;

    private async Task StartTaskAsync()
    {
        var wizard = new TaskLaunchWindow(Session);
        if (!await ShowEditorAsync(wizard) || wizard.Result is not { } task) return;
        SetStatus(L10n.Get("TaskFlow.Creating"));
        var commit = await TaskGit.CreateAsync(task);
        if (closing) return;
        try
        {
            Session.LaunchNewTask(task, commit);
            SetStatus(L10n.Format("TaskFlow.Launched", task.Name));
        }
        catch (Exception error)
        {
            SetStatus(L10n.Format("TaskFlow.LaunchFailed", task.Directory, error.Message));
        }
    }

    private bool CanReviewAgentChanges(AgentInboxEntry entry) => entry.Status == "done" && Session.AgentTaskContext(entry) is not null;

    private string? WorktreeChangeSummary(AgentInboxEntry entry)
    {
        if (closing || entry.Status != "done" || Session.AgentTaskContext(entry) is not { } context) return null;
        var cachedRoot = Session.Git.Cached(context.Directory)?.Current.Path;
        var folder = cachedRoot ?? context.Directory;
        var key = (OperatingSystem.IsWindows() ? folder.ToUpperInvariant() : folder, context.BaseCommit ?? "");
        var previous = taskSummaries.GetValueOrDefault(key);
        if (previous.ExpiresAt <= Environment.TickCount64 && pendingTaskSummaries.Count < 4 && pendingTaskSummaries.Add(key))
            _ = LoadSummaryAsync();
        return previous.Counts is { } counts ? L10n.Format("TaskFlow.Changes", counts.Added, counts.Modified) : null;

        async Task LoadSummaryAsync()
        {
            (int, int)? result = null;
            var token = recoveryLifetime.Token;
            try
            {
                result = await Task.Run(async () =>
                {
                    var directory = cachedRoot ?? await TaskGit.RootAsync(context.Directory, token);
                    var baseline = context.BaseDirectory is not { Length: > 0 } expected || AgentResume.SameDirectory(directory, expected)
                        ? context.BaseCommit : null;
                    var files = await TaskGit.WorktreeChangesAsync(directory, baseline, token);
                    var added = files.Count(change => change.IsNew);
                    return (added, files.Count - added);
                }, token);
            }
            catch (Exception error) when (error is IOException or UnauthorizedAccessException or InvalidOperationException or
                TimeoutException or OperationCanceledException or System.ComponentModel.Win32Exception or ArgumentException) { }
            finally { pendingTaskSummaries.Remove(key); }
            if (closing) return;
            if (taskSummaries.Count >= 96 && !taskSummaries.ContainsKey(key))
                taskSummaries.Remove(taskSummaries.MinBy(item => item.Value.ExpiresAt).Key);
            taskSummaries[key] = (Environment.TickCount64 + (result.HasValue ? 15_000 : 60_000), result);
            if (summaryRefreshQueued) return;
            summaryRefreshQueued = true;
            Avalonia.Threading.Dispatcher.UIThread.Post(() =>
            {
                summaryRefreshQueued = false;
                if (!closing) agentActivityCard?.Refresh();
            }, Avalonia.Threading.DispatcherPriority.Background);
        }
    }

    private async Task ReviewAgentChangesAsync(AgentInboxEntry entry)
    {
        if (closing || entry.Status != "done" || Session.AgentTaskContext(entry) is not { } context) return;
        CloseAgentActivity();
        var repo = await TaskGit.InspectAsync(context.Directory, recoveryLifetime.Token);
        if (context.BaseDirectory is { Length: > 0 } expected && !AgentResume.SameDirectory(repo.Root, expected))
            context = context with { BaseCommit = null };
        var files = await TaskGit.WorktreeChangesAsync(repo.Root, context.BaseCommit, recoveryLifetime.Token);
        if (closing) return;
        var shared = Session.Panels.Count(panel => Session.GitFolder(panel) is { } folder &&
            (GitWorktrees.SamePath(folder, repo.Root) || GitWorktrees.SamePath(Session.Git.Cached(folder)?.Current.Path, repo.Root))) > 1;
        await ShowEditorAsync(new TaskReviewWindow(repo, context, files, shared));
    }
}
