using System.ComponentModel;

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
            if (cache.TryGetValue(path, out var saved) && (!saved.Lookup.IsCompleted || !refresh && now < saved.Expiry))
                return saved.Lookup;
            if (cache.Count >= 192 && !cache.ContainsKey(path))
            {
                var expired = cache.Where(entry => entry.Value.Lookup.IsCompleted).DefaultIfEmpty().MinBy(entry => entry.Value.Expiry);
                if (expired.Key is null) return Task.FromResult<GitCheckout?>(null);
                cache.Remove(expired.Key);
            }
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
            var result = await TaskProcesses.RunAsync(git, path, ["-c", "core.fsmonitor=false", "worktree", "list", "--porcelain", "-z"],
                readOnly: true, outputLimit: 512 * 1024, timeout: TimeSpan.FromSeconds(4)).ConfigureAwait(false);
            return result is { ExitCode: 0, OutputTruncated: false } ? Parse(result.Output, path) : null;
        }
        catch (Exception error) when (error is Win32Exception or IOException or UnauthorizedAccessException or InvalidOperationException or TimeoutException) { return null; }
        finally { Processes.Release(); }
    }

    internal static string? FindGit() => TaskProcesses.FindExecutable("git");
}

internal sealed partial class WorkspaceSession
{
    internal GitWorktrees Git { get; } = new();

    internal string? GitFolder(RuntimePanel panel) => panel.Record.ProjectDirectory ??
        Config.Projects.FirstOrDefault(project => project.Id == panel.ProjectId)?.Commands
            .FirstOrDefault(command => command.Id == panel.CommandId)?.Directory;
}
