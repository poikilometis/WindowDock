using System.ComponentModel;
using System.Diagnostics;

namespace WindowDock;

internal sealed record GitWorktree(string Path, string Branch, string Head, bool Bare, bool Prunable)
{
    internal string Label => Branch.Length > 0 ? Branch : Head[..Math.Min(8, Head.Length)];
}

internal sealed record GitCheckout(string Repository, GitWorktree Current, IReadOnlyList<GitWorktree> Worktrees)
{
    internal string Detail => string.Join(" · ", new[] { Repository, Current.Label }.Where(value => value.Length > 0));
}

internal sealed class GitWorktrees
{
    private static readonly StringComparer Paths = OperatingSystem.IsWindows() ? StringComparer.OrdinalIgnoreCase : StringComparer.Ordinal;
    private static readonly SemaphoreSlim Processes = new(4);
    private readonly Dictionary<string, (long Expiry, Task<GitCheckout?> Lookup)> cache = new(Paths);

    internal Task<GitCheckout?> FindAsync(string? folder, bool refresh = false)
    {
        var path = Normalize(folder);
        if (path is null) return Task.FromResult<GitCheckout?>(null);
        lock (cache)
        {
            var now = Environment.TickCount64;
            if (!refresh && cache.TryGetValue(path, out var saved) && now < saved.Expiry) return saved.Lookup;
            if (cache.Count >= 192) cache.Remove(cache.MinBy(pair => pair.Value.Expiry).Key);
            var lookup = Task.Run(() => ReadAsync(path));
            cache[path] = (now + 30_000, lookup);
            return lookup;
        }
    }

    internal GitCheckout? Cached(string? folder)
    {
        var path = Normalize(folder);
        lock (cache)
            return path is not null && cache.TryGetValue(path, out var saved) && saved.Lookup.IsCompletedSuccessfully
                ? saved.Lookup.Result : null;
    }

    private static string? Normalize(string? path)
    {
        if (string.IsNullOrWhiteSpace(path)) return null;
        try { return Path.TrimEndingDirectorySeparator(Path.GetFullPath(Environment.ExpandEnvironmentVariables(path))); }
        catch (Exception error) when (error is ArgumentException or IOException or NotSupportedException) { return null; }
    }

    internal static GitCheckout? Parse(string output, string folder)
    {
        List<GitWorktree> trees = [];
        string? path = null;
        string branch = "", head = "";
        var bare = false;
        var prunable = false;
        foreach (var line in output.Split('\0'))
        {
            if (line.Length == 0)
            {
                if (path is not null) trees.Add(new(path, branch, head, bare, prunable));
                path = null;
                branch = head = "";
                bare = prunable = false;
            }
            else if (line.StartsWith("worktree ", StringComparison.Ordinal)) path = Normalize(line[9..]);
            else if (line.StartsWith("branch refs/heads/", StringComparison.Ordinal)) branch = line[18..];
            else if (line.StartsWith("HEAD ", StringComparison.Ordinal)) head = line[5..];
            else if (line == "bare") bare = true;
            else if (line.StartsWith("prunable", StringComparison.Ordinal)) prunable = true;
        }
        var available = trees.Where(tree => !tree.Bare && !tree.Prunable).ToArray();
        var current = available.Where(tree => Contains(tree.Path, folder)).MaxBy(tree => tree.Path.Length);
        if (current is null) return null;
        var root = Path.GetFileName(trees[0].Path);
        return new(root.Length == 0 ? trees[0].Path : root, current, available);
    }

    internal static bool SamePath(string? first, string? second) =>
        first is not null && second is not null && Paths.Equals(first, second);

    private static bool Contains(string root, string folder) =>
        Paths.Equals(root, folder) || folder.StartsWith(Path.EndsInDirectorySeparator(root) ? root : root + Path.DirectorySeparatorChar,
            OperatingSystem.IsWindows() ? StringComparison.OrdinalIgnoreCase : StringComparison.Ordinal);

    private static async Task<GitCheckout?> ReadAsync(string path)
    {
        await Processes.WaitAsync().ConfigureAwait(false);
        try
        {
            if (!Directory.Exists(path) || FindGit() is not { } git) return null;
            var start = new ProcessStartInfo(git)
            {
                UseShellExecute = false, CreateNoWindow = true, RedirectStandardOutput = true, RedirectStandardError = true,
                StandardOutputEncoding = System.Text.Encoding.UTF8
            };
            foreach (var arg in new[] { "-C", path, "worktree", "list", "--porcelain", "-z" }) start.ArgumentList.Add(arg);
            foreach (var variable in new[] { "GIT_DIR", "GIT_WORK_TREE", "GIT_COMMON_DIR" }) start.Environment.Remove(variable);
            start.Environment["GIT_OPTIONAL_LOCKS"] = "0";
            using var timeout = new CancellationTokenSource(TimeSpan.FromSeconds(4));
            using var process = Process.Start(start);
            if (process is null) return null;
            try
            {
                var output = process.StandardOutput.ReadToEndAsync(timeout.Token);
                var errors = process.StandardError.ReadToEndAsync(timeout.Token);
                await Task.WhenAll(output, errors, process.WaitForExitAsync(timeout.Token)).ConfigureAwait(false);
                return process.ExitCode == 0 ? Parse(await output.ConfigureAwait(false), path) : null;
            }
            catch (OperationCanceledException)
            {
                if (!process.HasExited) process.Kill();
                return null;
            }
        }
        catch (Exception error) when (error is Win32Exception or IOException or UnauthorizedAccessException or InvalidOperationException) { return null; }
        finally { Processes.Release(); }
    }

    internal static string? FindGit()
    {
        var name = OperatingSystem.IsWindows() ? "git.exe" : "git";
        var components = (Environment.GetEnvironmentVariable("PATH") ?? "").Split(Path.PathSeparator);
        return components.Select(component => component.Trim().Trim('"')).Where(Path.IsPathFullyQualified)
            .Select(component => Path.Combine(component, name)).FirstOrDefault(File.Exists);
    }
}

internal sealed partial class WorkspaceSession
{
    internal GitWorktrees Git { get; } = new();

    internal string? GitFolder(RuntimePanel panel) => panel.Record.ProjectDirectory ??
        Config.Projects.FirstOrDefault(project => project.Id == panel.ProjectId)?.Commands
            .FirstOrDefault(command => command.Id == panel.CommandId)?.Directory;
}
