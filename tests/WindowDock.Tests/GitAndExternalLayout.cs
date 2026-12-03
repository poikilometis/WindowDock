using System.Drawing;
using System.Diagnostics;
using System.Text.Json;
using WindowDock;

namespace WindowDock.Tests;

internal static partial class Program
{
    private static async Task GitAndExternalLayoutAsync()
    {
        TaskServiceMetadata();
        var repo = Path.Combine(root, "Git fixture");
        var nested = Path.Combine(repo, "Feature branch");
        var detached = Path.Combine(root, "日本語");
        var stale = Path.Combine(root, "stale");
        var output = string.Join('\0', "worktree " + repo, "HEAD aaaaaaaa", "branch refs/heads/main", "",
            "worktree " + nested, "HEAD bbbbbbbb", "branch refs/heads/feature/widgets", "",
            "worktree " + detached, "HEAD cb68dd855909", "detached", "",
            "worktree " + stale, "HEAD abc", "prunable gitdir missing", "", "");
        var checkout = GitWorktrees.Parse(output, Path.Combine(nested, "src"));
        Check(checkout?.Repository == "Git fixture" && checkout.Current.Branch == "feature/widgets" &&
            checkout.Worktrees.Count == 3, "Git worktree selection used the wrong repo, branch or folder.");
        Check(GitWorktrees.Parse(output, detached)?.Current.Label == "cb68dd85", "Detached checkout did not show a short object ID.");
        Check(GitWorktrees.Parse(output, nested + "-other")?.Current.Branch == "main", "A sibling with a shared path prefix was mistaken for a worktree.");
        Check(GitWorktrees.Parse(output, stale) is null && GitWorktrees.Parse(output, repo + "-other") is null,
            "A prunable or unrelated worktree was selected.");

        using var session = Session(new FakeBackend());
        var tab = session.Current;
        tab.Columns = 1;
        tab.Capacity = 10;
        var panels = Enumerable.Range(1, 10).Select(index => session.Attach(Candidate(index))).ToArray();
        foreach (var panel in panels.Where(panel => panel.LayoutSlot % 2 == 0)) panel.Record.Linked = true;
        var monitor = new Rectangle(-1920, -180, 1920, 900);
        foreach (var mode in new[] { "grid", "master", "dual", "adaptive", "stack", "custom" })
        {
            tab.Layout = mode;
            var tiles = session.PlanExternalLayout(tab, monitor, 1.5);
            Check(tiles.Select(tile => tile.Panel).SequenceEqual(panels.Where(panel => panel.Record.Linked)), "Desktop layout lost linked slots or included docked windows.");
            Check(tiles.All(tile => monitor.Contains(tile.Bounds) && tile.Bounds.Width > 0 && tile.Bounds.Height > 0),
                "External layout overflowed the monitor on a large-DPI screen.");
            Check(tiles.All(tile => tiles.All(other => tile == other || !tile.Bounds.IntersectsWith(other.Bounds))), "External tiles overlap.");
        }
        report.Add("PASS worktree metadata parsing, detached checkouts, and linked-window layout within a high-DPI monitor work area.");

        if (GitWorktrees.FindGit() is not { } git) return;
        Directory.CreateDirectory(repo);
        var other = Path.Combine(root, "Git worktree 日本語");
        var isolatedConfig = Path.Combine(repo, "empty.conf");
        File.WriteAllText(isolatedConfig, "");
        var emptyHooks = Directory.CreateDirectory(Path.Combine(repo, "empty-hooks")).FullName;
        await RunGit("init", "--initial-branch=main");
        File.WriteAllText(Path.Combine(repo, "tracked.txt"), "base\n");
        byte[] rawBaseline = [0xFF, 0xFE, 0x78, 0x00, 0x0A, 0x00];
        File.WriteAllBytes(Path.Combine(repo, "original.bin"), rawBaseline);
        await RunGit("add", "--", "tracked.txt", "original.bin");
        await RunGit("-c", "user.name=WindowDock Test", "-c", "user.email=fixture@example.invalid",
            "-c", "core.hooksPath=" + emptyHooks, "commit", "--allow-empty", "--no-gpg-sign", "-m", "Fixture");
        await RunGit("worktree", "add", "-b", "feature/actual", other);
        var subfolder = Directory.CreateDirectory(Path.Combine(other, "src")).FullName;
        var detected = await new GitWorktrees().FindAsync(subfolder);
        Check(detected?.Current.Branch == "feature/actual" && GitWorktrees.SamePath(detected.Current.Path, other) &&
            detected.Worktrees.Count == 2, "Git worktree discovery failed on a real repository.");
        report.Add("PASS Git worktree discovery against a real repository with two checkouts.");
        var source = await TaskGit.InspectAsync(repo);
        await RunGit("remote", "add", "upstream", "https://github.com/example/project.git");
        Check(await TaskGit.GitHubRemoteAsync(repo, "upstream", CancellationToken.None) == "example/project",
            "The GitHub target did not recognize the configured upstream remote.");
        var taskDir = Path.Combine(root, "Git worktree — task");
        var profile = ProjectProfile.Create(tab.Id);
        var template = ProjectCommand.Create();
        var task = new WorkspaceTaskRequest(source, "main", TaskGit.ProposeBranch("Review changes"), taskDir,
            "Review changes", new(profile, template), "https://github.com/example/project/issues/42");
        var metadataDestination = Path.Combine(repo, ".git", "task-checkout");
        var metadataRejected = false;
        try { await TaskGit.CreateAsync(task with { Directory = metadataDestination }); }
        catch (IOException) { metadataRejected = true; }
        Check(metadataRejected && !Directory.Exists(metadataDestination), "A task could write inside Git metadata.");

        using (var cancelled = new CancellationTokenSource())
        {
            cancelled.Cancel();
            var stopped = false;
            var attemptedCheckout = false;
            try { await TaskGit.CreateAsync(task, cancelled.Token, () => attemptedCheckout = true); }
            catch (OperationCanceledException) { stopped = true; }
            Check(stopped && !attemptedCheckout && !Directory.Exists(taskDir), "A cancelled task entered the checkout stage.");
        }
        var baseCommit = await TaskGit.CreateAsync(task);
        var current = await TaskGit.InspectAsync(taskDir);
        Check(current.Branch == task.Branch && current.Head == baseCommit && source.Head == baseCommit, "New task worktree has the wrong base or branch.");
        File.WriteAllText(Path.Combine(taskDir, "tracked.txt"), "task\n");
        File.WriteAllText(Path.Combine(taskDir, "新しい ملف.txt"), "new\n");
        await RunGit("-C", taskDir, "add", "--", "tracked.txt");
        await RunGit("-C", taskDir, "-c", "user.name=WindowDock Test", "-c", "user.email=fixture@example.invalid",
            "-c", "core.hooksPath=" + emptyHooks, "commit", "--no-gpg-sign", "-m", "Task change");
        var indexOverride = Environment.GetEnvironmentVariable("GIT_INDEX_FILE");
        try
        {
            Environment.SetEnvironmentVariable("GIT_INDEX_FILE", Path.Combine(root, "unrelated-index"));
            Check(await TaskGit.WorktreeCountsAsync(taskDir, baseCommit, CancellationToken.None) == (1, 1),
                "Git change counts used an ambient index from another worktree.");
        }
        finally { Environment.SetEnvironmentVariable("GIT_INDEX_FILE", indexOverride); }
        var changes = await TaskGit.WorktreeChangesAsync(taskDir, baseCommit);
        Check(changes.Count == 2 && changes.Any(change => change is { Path: "tracked.txt", IsNew: false }) &&
            changes.Any(change => change is { Path: "新しい ملف.txt", IsNew: true, IsUntracked: true }),
            "Worktree review omitted committed changes or untracked Unicode paths.");
        var diff = await TaskGit.DiffAsync(taskDir, changes.First(change => !change.IsNew), baseCommit);
        Check(diff.Contains("+task", StringComparison.Ordinal) && File.ReadAllText(Path.Combine(repo, "tracked.txt")).Trim() == "base",
            "Task diff used the original checkout or included the wrong changes.");
        var untracked = changes.Single(change => change.IsUntracked);
        Check((await TaskGit.DiffAsync(taskDir, untracked, baseCommit)).Contains("+new", StringComparison.Ordinal) &&
            (await TaskGit.BaselineAsync(taskDir, untracked, baseCommit)) is { Length: 0 },
            "The editor diff could not compare an untracked file to an empty baseline.");
        File.Delete(Path.Combine(taskDir, "original.bin"));
        var deleted = (await TaskGit.WorktreeChangesAsync(taskDir, baseCommit)).Single(change => change.Path == "original.bin");
        Check((await TaskGit.BaselineAsync(taskDir, deleted, baseCommit))?.SequenceEqual(rawBaseline) == true &&
            (await TaskGit.DiffAsync(taskDir, deleted, baseCommit)).Contains("deleted file mode", StringComparison.Ordinal),
            "The editor diff could not recover the byte-exact baseline and patch of a deleted file.");
        var large = Path.Combine(Directory.CreateDirectory(Path.Combine(taskDir, "Nested folder")).FullName, "large.txt");
        File.WriteAllText(large, new string('x', 280 * 1024) + "\nlast line\n");
        var largeChange = new WorktreeChange("Nested folder/large.txt", IsNew: true, IsUntracked: true);
        Check((await TaskGit.DiffAsync(taskDir, largeChange, baseCommit)).EndsWith(L10n.Get("TaskFlow.PreviewTruncated"), StringComparison.Ordinal) &&
            (await TaskGit.DiffAsync(taskDir, largeChange, baseCommit, complete: true)).Contains("+last line", StringComparison.Ordinal),
            "A large diff was silently truncated in review or saved as an incomplete patch.");
        await RunGit("-C", taskDir, "rm", "--cached", "--", "tracked.txt");
        Check(File.Exists(Path.Combine(taskDir, "tracked.txt")) && (await TaskGit.WorktreeChangesAsync(taskDir, baseCommit))
            .Single(change => change.Path == "tracked.txt").IsDeleted, "A staged deletion was disguised as an existing working file.");
        var duplicateRejected = false;
        try { await TaskGit.CreateAsync(task with { Directory = Path.Combine(root, "duplicate") }); }
        catch (InvalidOperationException) { duplicateRejected = true; }
        Check(duplicateRejected && !Directory.Exists(Path.Combine(root, "duplicate")), "Duplicate task branch was created.");
        template.Directory = taskDir;
        template.TaskIssueUrl = task.IssueUrl;
        template.TaskBaseCommit = baseCommit;
        profile.Commands.Add(template);
        session.Config.Projects.Add(profile);
        var replay = new AgentSignal { SessionKey = "codex:offline-task", Status = "done", Provider = "codex",
            Directory = taskDir, EventUtcTicks = DateTime.UtcNow.Ticks };
        var replayed = await session.ReplayAgentOutboxAsync([new("fixture", replay, AgentDirectoryHint.FromPath(taskDir))]);
        var completed = session.InboxEntries(DateTime.UtcNow).Single(entry => entry.Key == replay.SessionKey);
        Check(replayed && completed.PanelId is null && session.AgentTaskContext(completed) is { } context &&
            context.Directory == taskDir && context.BaseCommit == baseCommit && context.IssueUrl == task.IssueUrl,
            "An offline completion lost the worktree and issue association after its window closed.");
        report.Add("PASS task worktree creation from the selected base, committed/untracked review, no source changes, and duplicate branch rejection.");

        async Task RunGit(params string[] args)
        {
            var start = new ProcessStartInfo(git)
            {
                UseShellExecute = false, CreateNoWindow = true, WorkingDirectory = repo,
                RedirectStandardError = true, RedirectStandardOutput = true
            };
            foreach (var variable in new[] { "GIT_DIR", "GIT_WORK_TREE", "GIT_COMMON_DIR" }) start.Environment.Remove(variable);
            start.Environment["GIT_CONFIG_NOSYSTEM"] = "1";
            start.Environment["GIT_CONFIG_GLOBAL"] = isolatedConfig;
            foreach (var arg in args) start.ArgumentList.Add(arg);
            using var process = Process.Start(start)!;
            var error = process.StandardError.ReadToEndAsync();
            var outputText = process.StandardOutput.ReadToEndAsync();
            await Task.WhenAll(error, outputText, process.WaitForExitAsync()).WaitAsync(TimeSpan.FromSeconds(15));
            Check(process.ExitCode == 0, "Could not create the Git worktree fixture: " + await error);
        }
    }

    private static void TaskServiceMetadata()
    {
        string[] agentKeys = ["ANTHROPIC_API_KEY", "WINDOWDOCK_GITHUB_AGENT_TOKEN", "WINDOWDOCK_LINEAR_API_KEY"];
        string[] gitHubKeys = ["GH_TOKEN", "GITHUB_TOKEN"];
        foreach (var executable in new[] { "git.exe", "gh.exe" })
        {
            var start = new ProcessStartInfo(executable);
            foreach (var name in agentKeys.Concat(gitHubKeys)) start.Environment[name] = "fixture";
            TaskProcesses.RemoveUnusedServiceCredentials(start);
            Check(agentKeys.All(name => !start.Environment.ContainsKey(name)) &&
                gitHubKeys.All(name => start.Environment.ContainsKey(name) == (executable == "gh.exe")),
                "A subprocess received unnecessary service credentials or GitHub CLI lost its authentication.");
        }
        Check(TaskServices.ParseGitHubRemote("git@github.com:poikilometis/WindowDock.git") == "poikilometis/WindowDock" &&
            TaskServices.ParseGitHubRemote("https://example.com/poikilometis/WindowDock") is null, "GitHub repository validation is incorrect.");
        Check(TaskServices.ParseTaskLink("https://github.com/poikilometis/WindowDock/issues/5") is { Id: "5", Provider: "github" } &&
            TaskServices.ParseTaskLink("https://linear.app/fixture/issue/WRK-12/review") is { Id: "WRK-12", Provider: "linear" } &&
            TaskServices.ParseTaskLink("https://not-github.com/poikilometis/WindowDock/issues/5") is null, "Issue link parsing accepted the wrong provider.");
        var repository = new TaskRepository(root, "2026", "", [], "poikilometis/WindowDock");
        using var document = JsonDocument.Parse("""
            { "number": 23, "title": "Worktree check", "url": "https://github.com/poikilometis/WindowDock/pull/23",
              "state": "OPEN", "headRefOid": "e821000000000000000000000000000000000000", "headRefName": "2026", "headRepository": {"name": "WindowDock"},
              "headRepositoryOwner": {"login": "poikilometis"}, "reviewDecision": "CHANGES_REQUESTED",
              "statusCheckRollup": [{"name": "Windows UI", "conclusion": "FAILURE",
              "detailsUrl":"https://github.com/poikilometis/WindowDock/actions/runs/5"}] }
            """);
        var pull = TaskServices.ParsePullRequest(document.RootElement, repository, "poikilometis/WindowDock");
        Check(pull.Checks.Single().Failed && pull.Checks.Single().Url is not null && pull.Review == "CHANGES_REQUESTED",
            "A failed CI check or review state was lost.");
        var mismatched = false;
        try { TaskServices.ParsePullRequest(document.RootElement, repository, "fork/WindowDock"); }
        catch (InvalidOperationException) { mismatched = true; }
        Check(mismatched, "Accepted a PR from a different source repository.");
        using var candidates = JsonDocument.Parse("[" + document.RootElement.GetRawText() + "," +
            document.RootElement.GetRawText().Replace("poikilometis", "unrelated", StringComparison.Ordinal)
                .Replace("23", "2026", StringComparison.Ordinal) + "]");
        Check(TaskServices.FindPullRequestNumber(candidates.RootElement, repository, "poikilometis/WindowDock") == 23,
            "A numeric branch matched a PR number or a different checkout's head.");
        Check(new TaskCheck("Cancelled CI", "CANCELLED", null).StatusLabel == "TaskFlow.CancelledCheck",
            "A cancelled check was displayed as pending.");
        var requested = TaskServices.ParseTaskLink("https://linear.app/fixture/issue/WRK-12/review")!;
        using var correctIssue = JsonDocument.Parse("""
            { "data": { "issue": { "title": "Review", "url": "https://linear.app/fixture/issue/WRK-12/review",
                "gitBranchName": "task/wrk-12" } } }
            """);
        Check(TaskServices.ParseLinearIssue(requested, correctIssue.RootElement).Branch == "task/wrk-12",
            "Linear lost the requested issue's suggested branch.");
        using var otherIssue = JsonDocument.Parse(correctIssue.RootElement.GetRawText().Replace("WRK-12", "WRK-13", StringComparison.Ordinal));
        mismatched = false;
        try { TaskServices.ParseLinearIssue(requested, otherIssue.RootElement); }
        catch (InvalidOperationException) { mismatched = true; }
        Check(mismatched, "Linear accepted another issue in the same workspace.");
    }
}
