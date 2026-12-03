using System.Drawing;
using System.Diagnostics;
using WindowDock;

namespace WindowDock.Tests;

internal static partial class Program
{
    private static async Task GitAndExternalLayoutAsync()
    {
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
        await RunGit("-c", "user.name=WindowDock Test", "-c", "user.email=fixture@example.invalid",
            "-c", "core.hooksPath=" + emptyHooks, "commit", "--allow-empty", "--no-gpg-sign", "-m", "Fixture");
        await RunGit("worktree", "add", "-b", "feature/actual", other);
        var subfolder = Directory.CreateDirectory(Path.Combine(other, "src")).FullName;
        var detected = await new GitWorktrees().FindAsync(subfolder);
        Check(detected?.Current.Branch == "feature/actual" && GitWorktrees.SamePath(detected.Current.Path, other) &&
            detected.Worktrees.Count == 2, "Git worktree discovery failed on a real repository.");
        report.Add("PASS Git worktree discovery against a real repository with two checkouts.");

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
}
