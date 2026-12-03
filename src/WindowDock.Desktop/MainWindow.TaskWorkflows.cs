using Avalonia.Controls;

namespace WindowDock;

internal sealed partial class MainWindow
{
    private readonly Dictionary<(string Folder, string Base, string ContextFolder), (long ExpiresAt, (int Added, int Modified)? Counts)> taskSummaries = [];
    private readonly HashSet<(string Folder, string Base, string ContextFolder)> pendingTaskSummaries = [];
    private bool summaryRefreshQueued;
    private bool creatingWorkspaceTask;
    private bool writingWorkspaceTask;
    private bool closeAfterTaskCreation;
    private bool reviewingWorkspaceTask;

    private async Task StartTaskAsync()
    {
        if (creatingWorkspaceTask || installingUpdate || closing) return;
        var wizard = new TaskLaunchWindow(Session);
        if (!await ShowEditorAsync(wizard) || wizard.Result is not { } task || closing || installingUpdate || creatingWorkspaceTask) return;
        SetStatus(L10n.Get("TaskFlow.Creating"));
        creatingWorkspaceTask = true;
        var token = recoveryLifetime.Token;
        try
        {
            var commit = await TaskGit.CreateAsync(task, token, () => writingWorkspaceTask = true);
            if (closing) return;
            if (closeAfterTaskCreation) Session.SaveNewTask(task, commit);
            else
            {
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
        }
        catch (OperationCanceledException) when (token.IsCancellationRequested) { }
        finally
        {
            creatingWorkspaceTask = writingWorkspaceTask = false;
            if (closeAfterTaskCreation && !closing)
            {
                closeAfterTaskCreation = false;
                Close();
            }
        }
    }

    private bool DeferCloseForTaskCreation(WindowClosingEventArgs args)
    {
        if (!writingWorkspaceTask || args.CloseReason != WindowCloseReason.WindowClosing) return false;
        args.Cancel = closeAfterTaskCreation = true;
        return true;
    }

    private bool CanReviewAgentChanges(AgentInboxEntry entry) => entry.Status == "done" && Session.AgentTaskContext(entry) is not null;

    private string? WorktreeChangeSummary(AgentInboxEntry entry)
    {
        if (closing || entry.Status != "done" || Session.AgentTaskContext(entry) is not { } context) return null;
        string folder;
        try { folder = Path.TrimEndingDirectorySeparator(Path.GetFullPath(Environment.ExpandEnvironmentVariables(context.Directory))); }
        catch (Exception error) when (error is ArgumentException or IOException or NotSupportedException) { return null; }
        var key = (OperatingSystem.IsWindows() ? folder.ToUpperInvariant() : folder, context.BaseCommit ?? "",
            context.BaseCommit is null ? "" : context.BaseDirectory ?? "");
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
                    var directory = await TaskGit.RootAsync(folder, token);
                    var baseline = context.BaseCommit is not null && await ContextMatchesAsync(context, directory, token)
                        ? context.BaseCommit : null;
                    return await TaskGit.WorktreeCountsAsync(directory, baseline, token);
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
        if (closing || reviewingWorkspaceTask || entry.Status != "done" || Session.AgentTaskContext(entry) is not { } context) return;
        reviewingWorkspaceTask = true;
        CloseAgentActivity();
        var token = recoveryLifetime.Token;
        try
        {
            var (repo, review, files) = await Task.Run(async () =>
            {
                var inspected = await TaskGit.InspectAsync(context.Directory, token);
                var matches = await ContextMatchesAsync(context, inspected.Root, token);
                var reviewContext = context with
                {
                    BaseCommit = matches && context.BaseCommit is not null ? context.BaseCommit : inspected.Head,
                    IssueUrl = matches ? context.IssueUrl : null
                };
                return (inspected, reviewContext, await TaskGit.WorktreeChangesAsync(inspected.Root, reviewContext.BaseCommit, token));
            }, token);
            if (closing) return;
            var shared = Session.Panels.Count(panel => Session.GitFolder(panel) is { } folder &&
                (GitWorktrees.SamePath(folder, repo.Root) || GitWorktrees.SamePath(Session.Git.Cached(folder)?.Current.Path, repo.Root))) > 1;
            await ShowEditorAsync(new TaskReviewWindow(repo, review, files, shared));
        }
        catch (OperationCanceledException) when (token.IsCancellationRequested) { }
        finally { reviewingWorkspaceTask = false; }
    }

    private static async Task<bool> ContextMatchesAsync(TaskContext context, string root, CancellationToken token)
    {
        if (context.BaseDirectory is not { Length: > 0 } expected || AgentResume.SameDirectory(root, expected)) return true;
        if (context.BaseCommit is null && context.IssueUrl is null) return true;
        try { return AgentResume.SameDirectory(root, await TaskGit.RootAsync(expected, token)); }
        catch (Exception error) when (error is IOException or UnauthorizedAccessException or InvalidOperationException or
            TimeoutException or System.ComponentModel.Win32Exception or ArgumentException or NotSupportedException) { return false; }
    }
}
