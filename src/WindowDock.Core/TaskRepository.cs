using System.Globalization;
using System.Text;

namespace WindowDock;

internal sealed record TaskRepository(string Root, string Branch, string Head, IReadOnlyList<string> Bases, string? GitHubRepository)
{
    internal string DefaultDirectory(string branch)
    {
        var parent = Path.GetDirectoryName(Root) ?? Root;
        var name = Path.GetFileName(Root);
        var invalid = Path.GetInvalidFileNameChars();
        return Path.Combine(parent, name + ".worktrees", new string(branch.Select(c => invalid.Contains(c) || c == '/' ? '-' : c).ToArray()));
    }
}

internal sealed record WorktreeChange(string Path, bool IsNew, bool IsUntracked = false, string? OriginalPath = null,
    bool IsDeleted = false);

internal static class TaskGit
{
    private static readonly TimeSpan ReadTimeout = TimeSpan.FromSeconds(10);
    private const int PreviewLimit = 256 * 1024;
    private const int ChangeOutputLimit = 8 * 1024 * 1024;

    internal static async Task<TaskRepository> InspectAsync(string folder, CancellationToken token = default)
    {
        var root = await RootAsync(folder, token);
        var branch = (await ReadAsync(root, token, "rev-parse", "--abbrev-ref", "HEAD")).TrimEnd('\r', '\n');
        var head = (await ReadAsync(root, token, "rev-parse", "--verify", "HEAD")).TrimEnd('\r', '\n');
        var branches = (await ReadAsync(root, token, "for-each-ref", "--format=%(refname:lstrip=2)", "refs/heads"))
            .Split(['\r', '\n'], StringSplitOptions.RemoveEmptyEntries);
        return new(root, branch, head, branches, await GitHubRemoteAsync(root, "origin", token));
    }

    internal static async Task<string?> GitHubRemoteAsync(string directory, string name, CancellationToken token)
    {
        var remote = await RunAsync(directory, ["remote", "get-url", "--", name], true, 4096, ReadTimeout, token);
        return remote.ExitCode == 0 && !remote.OutputTruncated ? TaskServices.ParseGitHubRemote(remote.Output.Trim()) : null;
    }

    internal static async Task<string> RootAsync(string folder, CancellationToken token = default)
    {
        folder = Path.GetFullPath(Environment.ExpandEnvironmentVariables(folder));
        if (!Directory.Exists(folder)) throw new DirectoryNotFoundException(L10n.Format("WorkspaceSession.FolderNotFound", folder));
        return Path.GetFullPath((await ReadAsync(folder, token, "rev-parse", "--show-toplevel")).TrimEnd('\r', '\n'));
    }

    internal static string ProposeBranch(string name)
    {
        var slug = new StringBuilder();
        var pendingDash = false;
        foreach (var c in name.ToLowerInvariant())
        {
            if (char.IsLetterOrDigit(c) || CharUnicodeInfo.GetUnicodeCategory(c) == UnicodeCategory.NonSpacingMark)
            {
                if (pendingDash && slug.Length > 0) slug.Append('-');
                slug.Append(c);
                pendingDash = false;
                if (slug.Length >= 50) break;
            }
            else pendingDash = true;
        }
        return "task/" + (slug.Length == 0 ? "work" : slug.ToString());
    }

    internal static async Task<string> CreateAsync(WorkspaceTaskRequest task, CancellationToken token = default, Action? beforeCheckout = null)
    {
        if (!task.Repository.Bases.Contains(task.BaseBranch, StringComparer.Ordinal) ||
            task.Repository.Bases.Contains(task.Branch, StringComparer.Ordinal))
            throw new InvalidOperationException(L10n.Get("TaskFlow.BranchConflict"));
        if (!Path.IsPathFullyQualified(task.Directory))
            throw new InvalidOperationException(L10n.Get("TaskFlow.AbsolutePath"));
        var destination = Path.TrimEndingDirectorySeparator(Path.GetFullPath(task.Directory));
        var parent = Path.GetDirectoryName(destination);
        if (parent is null || File.Exists(destination) || Directory.Exists(destination))
            throw new IOException(L10n.Get("TaskFlow.FolderExists"));
        if (task.Branch.StartsWith('-')) throw new InvalidOperationException(L10n.Get("TaskFlow.BranchConflict"));
        await ReadAsync(task.Repository.Root, token, "check-ref-format", "refs/heads/" + task.Branch);
        var commit = (await ReadAsync(task.Repository.Root, token, "rev-parse", "--verify", "refs/heads/" + task.BaseBranch)).TrimEnd('\r', '\n');
        if (!IsCommitId(commit)) throw new InvalidOperationException(L10n.Get("TaskFlow.BranchConflict"));
        var metadata = (await ReadAsync(task.Repository.Root, token, "rev-parse", "--git-common-dir")).TrimEnd('\r', '\n');
        var commonDirectory = Path.GetFullPath(metadata, task.Repository.Root);
        if (Inside(ResolveFolder(commonDirectory), ResolveFolder(destination)))
            throw new IOException(L10n.Get("TaskFlow.WorktreeInGitMetadata"));
        token.ThrowIfCancellationRequested();
        beforeCheckout?.Invoke();
        Directory.CreateDirectory(parent);
        var result = await RunAsync(task.Repository.Root, ["worktree", "add", "-b", task.Branch, "--", destination, commit],
            false, 4096, TimeSpan.FromMinutes(3), token);
        RequireSuccess(result);
        return commit;
    }

    internal static bool IsCommitId(string? value) => value is { Length: 40 or 64 } && value.All(char.IsAsciiHexDigit);

    internal static async Task<IReadOnlyList<WorktreeChange>> WorktreeChangesAsync(string directory, string? baseCommit,
        CancellationToken token = default)
    {
        var changes = await ReadChangesAsync(directory, baseCommit, token);
        return changes.Values.OrderBy(item => item.Path, StringComparer.Ordinal).ToArray();
    }

    internal static async Task<(int Added, int Modified)> WorktreeCountsAsync(string directory, string? baseCommit, CancellationToken token)
    {
        var changes = await ReadChangesAsync(directory, baseCommit, token);
        var added = changes.Values.Count(change => change.IsNew);
        return (added, changes.Count - added);
    }

    private static async Task<Dictionary<string, WorktreeChange>> ReadChangesAsync(string directory, string? baseCommit, CancellationToken token)
    {
        var reference = IsCommitId(baseCommit) ? baseCommit! : "HEAD";
        var tracked = await RunAsync(directory,
            ["diff", "--no-ext-diff", "--no-textconv", "--find-renames", "--name-status", "-z", reference],
            true, ChangeOutputLimit, ReadTimeout, token);
        RequireComplete(tracked);
        var untracked = await RunAsync(directory, ["ls-files", "--others", "--exclude-standard", "-z"],
            true, ChangeOutputLimit, ReadTimeout, token);
        RequireComplete(untracked);
        var files = new Dictionary<string, WorktreeChange>(StringComparer.Ordinal);
        foreach (var change in ParseChanges(tracked.Output)) files.TryAdd(change.Path, change);
        foreach (var name in untracked.Output.Split('\0', StringSplitOptions.RemoveEmptyEntries))
            files.TryAdd(name, new WorktreeChange(name, IsNew: true, IsUntracked: true));
        return files;
    }

    internal static IReadOnlyList<WorktreeChange> ParseChanges(string status)
    {
        var records = status.Split('\0');
        var changes = new List<WorktreeChange>();
        for (var index = 0; index + 2 < records.Length; index += 2)
        {
            var change = records[index];
            var file = records[index + 1];
            if (change.Length == 0 || file.Length == 0) continue;
            if (change[0] is 'R' or 'C')
            {
                if (index + 3 >= records.Length) break;
                changes.Add(new(records[index + 2], change[0] == 'C', OriginalPath: file));
                index++;
            }
            else changes.Add(new(file, change[0] == 'A', IsDeleted: change[0] == 'D'));
        }
        return changes;
    }

    internal static async Task<string> DiffAsync(string directory, WorktreeChange change, string? baseCommit,
        CancellationToken token = default, bool complete = false)
    {
        WorkingPath(directory, change.Path);
        if (change.OriginalPath is { } originalPath) WorkingPath(directory, originalPath);
        var limit = complete ? ChangeOutputLimit : PreviewLimit;
        TaskProcesses.CommandResult result;
        if (change.IsUntracked)
        {
            result = await RunAsync(directory,
                ["diff", "--no-index", "--no-ext-diff", "--no-textconv", "--no-color", "--", "/dev/null", change.Path],
                true, limit, ReadTimeout, token);
            if (result.ExitCode != 1 || result.Output.Length == 0) RequireSuccess(result);
        }
        else
        {
            var reference = IsCommitId(baseCommit) ? baseCommit! : "HEAD";
            string[] arguments = ["--literal-pathspecs", "diff", "--no-ext-diff", "--no-textconv", "--no-color", reference, "--", change.Path];
            if (change.OriginalPath is { } original) arguments = [.. arguments, original];
            result = await RunAsync(directory, arguments, true, limit, ReadTimeout, token);
            RequireSuccess(result);
        }
        if (!result.OutputTruncated) return result.Output;
        if (complete) throw new IOException(L10n.Get("TaskFlow.OutputTooLarge"));
        return result.Output + Environment.NewLine + L10n.Get("TaskFlow.PreviewTruncated");
    }

    internal static async Task<byte[]?> BaselineAsync(string directory, WorktreeChange change, string? baseCommit,
        CancellationToken token = default)
    {
        if (change.IsNew && change.OriginalPath is null) return [];
        var reference = IsCommitId(baseCommit) ? baseCommit! : "HEAD";
        var path = change.OriginalPath ?? change.Path;
        WorkingPath(directory, path);
        var git = GitWorktrees.FindGit() ?? throw new InvalidOperationException(L10n.Get("TaskFlow.GitMissing"));
        var result = await TaskProcesses.RunBytesAsync(git, directory, ["cat-file", "blob", reference + ":" + path],
            2 * 1024 * 1024, ReadTimeout, token);
        if (result.ExitCode != 0) throw new InvalidOperationException(L10n.Format("TaskFlow.GitError", result.Error.Trim()));
        return result.Output;
    }

    private static async Task<string> ReadAsync(string directory, CancellationToken token, params string[] arguments)
    {
        var result = await RunAsync(directory, arguments, true, PreviewLimit, ReadTimeout, token);
        RequireComplete(result);
        return result.Output;
    }

    private static Task<TaskProcesses.CommandResult> RunAsync(string directory, string[] arguments, bool readOnly, int limit,
        TimeSpan timeout, CancellationToken token)
    {
        var git = GitWorktrees.FindGit() ?? throw new InvalidOperationException(L10n.Get("TaskFlow.GitMissing"));
        if (readOnly) arguments = ["-c", "core.fsmonitor=", .. arguments];
        return TaskProcesses.RunAsync(git, directory, arguments, readOnly, limit, timeout, token);
    }

    private static void RequireSuccess(TaskProcesses.CommandResult result)
    {
        if (result.ExitCode != 0) throw new InvalidOperationException(L10n.Format("TaskFlow.GitError", result.Error.Trim()));
    }

    private static void RequireComplete(TaskProcesses.CommandResult result)
    {
        RequireSuccess(result);
        if (result.OutputTruncated) throw new IOException(L10n.Get("TaskFlow.OutputTooLarge"));
    }

    internal static string WorkingPath(string directory, string relative)
    {
        var invalid = Path.GetInvalidFileNameChars();
        if (relative.Split('/').Any(part => part is "" or "." or ".." || part.IndexOfAny(invalid) >= 0))
            throw new FileNotFoundException(L10n.Get("TaskFlow.FileMissing"));
        var path = Path.GetFullPath(relative, directory);
        if (!Inside(directory, path)) throw new FileNotFoundException(L10n.Get("TaskFlow.FileMissing"));
        for (var parent = Path.GetDirectoryName(path); parent is not null && !AgentResume.SameDirectory(parent, directory);
            parent = Path.GetDirectoryName(parent))
        {
            if (IsLink(parent)) throw new IOException(L10n.Get("TaskFlow.LinkedPath"));
        }
        return path;
    }

    internal static bool IsLink(string path)
    {
        try
        {
            var attributes = File.GetAttributes(path);
            return (attributes & FileAttributes.ReparsePoint) != 0 &&
                ((attributes & FileAttributes.Directory) != 0 ? Directory.ResolveLinkTarget(path, false) : File.ResolveLinkTarget(path, false)) is not null;
        }
        catch (FileNotFoundException) { return false; }
        catch (DirectoryNotFoundException) { return false; }
    }

    private static string ResolveFolder(string path)
    {
        var folder = Path.GetPathRoot(path)!;
        var segments = path[folder.Length..].Split(
            [Path.DirectorySeparatorChar, Path.AltDirectorySeparatorChar], StringSplitOptions.RemoveEmptyEntries);
        foreach (var segment in segments)
        {
            folder = Path.Combine(folder, segment);
            if (IsLink(folder)) folder = Directory.ResolveLinkTarget(folder, true)?.FullName ?? folder;
        }
        return folder;
    }

    private static bool Inside(string directory, string path)
    {
        var relative = Path.GetRelativePath(directory, path);
        return !Path.IsPathRooted(relative) && relative != ".." &&
            !relative.StartsWith(".." + Path.DirectorySeparatorChar, StringComparison.Ordinal);
    }
}
