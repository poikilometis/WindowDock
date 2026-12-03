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

internal sealed record WorktreeChange(string Path, bool IsNew, bool IsUntracked = false, string? OriginalPath = null);

internal static class TaskGit
{
    private static readonly TimeSpan ReadTimeout = TimeSpan.FromSeconds(10);

    internal static async Task<TaskRepository> InspectAsync(string folder, CancellationToken token = default)
    {
        var root = await RootAsync(folder, token);
        var branch = (await ReadAsync(root, token, "rev-parse", "--abbrev-ref", "HEAD")).TrimEnd('\r', '\n');
        var head = (await ReadAsync(root, token, "rev-parse", "--verify", "HEAD")).TrimEnd('\r', '\n');
        var branches = (await ReadAsync(root, token, "for-each-ref", "--format=%(refname:lstrip=2)", "refs/heads"))
            .Split(['\r', '\n'], StringSplitOptions.RemoveEmptyEntries);
        var remote = await RunAsync(root, ["remote", "get-url", "origin"], true, 4096, ReadTimeout, token);
        return new(root, branch, head, branches, remote.ExitCode == 0 ? TaskServices.ParseGitHubRemote(remote.Output.Trim()) : null);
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

    internal static async Task<string> CreateAsync(WorkspaceTaskRequest task, CancellationToken token = default)
    {
        if (!task.Repository.Bases.Contains(task.BaseBranch, StringComparer.Ordinal) ||
            task.Repository.Bases.Contains(task.Branch, StringComparer.Ordinal))
            throw new InvalidOperationException(L10n.Get("TaskFlow.BranchConflict"));
        if (!Path.IsPathFullyQualified(task.Directory))
            throw new InvalidOperationException(L10n.Get("TaskFlow.AbsolutePath"));
        var parent = Path.GetDirectoryName(task.Directory);
        if (parent is null || File.Exists(task.Directory) || Directory.Exists(task.Directory))
            throw new IOException(L10n.Get("TaskFlow.FolderExists"));
        if (task.Branch.StartsWith('-')) throw new InvalidOperationException(L10n.Get("TaskFlow.BranchConflict"));
        await ReadAsync(task.Repository.Root, token, "check-ref-format", "refs/heads/" + task.Branch);
        var commit = (await ReadAsync(task.Repository.Root, token, "rev-parse", "--verify", "refs/heads/" + task.BaseBranch)).TrimEnd('\r', '\n');
        if (!IsCommitId(commit)) throw new InvalidOperationException(L10n.Get("TaskFlow.BranchConflict"));
        Directory.CreateDirectory(parent);
        var result = await RunAsync(task.Repository.Root, ["worktree", "add", "-b", task.Branch, "--", task.Directory, commit],
            false, 4096, TimeSpan.FromMinutes(3), token);
        RequireSuccess(result);
        return commit;
    }

    internal static bool IsCommitId(string? value) => value is { Length: 40 or 64 } && value.All(char.IsAsciiHexDigit);

    internal static async Task<IReadOnlyList<WorktreeChange>> WorktreeChangesAsync(string directory, string? baseCommit,
        CancellationToken token = default)
    {
        var reference = IsCommitId(baseCommit) ? baseCommit! : "HEAD";
        var tracked = await ReadAsync(directory, token, "diff", "--no-ext-diff", "--no-textconv", "--find-renames", "--name-status", "-z", reference);
        var untracked = await ReadAsync(directory, token, "ls-files", "--others", "--exclude-standard", "-z");
        var files = ParseChanges(tracked).Concat(untracked.Split('\0').SkipLast(1)
            .Where(item => item.Length > 0).Select(item => new WorktreeChange(item, true, true)));
        return files.DistinctBy(item => item.Path).OrderBy(item => item.Path, StringComparer.Ordinal).ToArray();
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
            else changes.Add(new(file, change[0] == 'A'));
        }
        return changes;
    }

    internal static async Task<string> DiffAsync(string directory, WorktreeChange change, string? baseCommit, CancellationToken token = default)
    {
        if (change.IsUntracked)
        {
            var patch = await RunAsync(directory,
                ["diff", "--no-index", "--no-ext-diff", "--no-textconv", "--no-color", "--", "/dev/null", change.Path],
                true, 256 * 1024, ReadTimeout, token);
            if (patch.ExitCode != 1 || patch.Output.Length == 0) RequireSuccess(patch);
            return patch.Output;
        }
        var reference = IsCommitId(baseCommit) ? baseCommit! : "HEAD";
        string[] arguments = ["--literal-pathspecs", "diff", "--no-ext-diff", "--no-textconv", "--no-color", reference, "--", change.Path];
        if (change.OriginalPath is { } original) arguments = [.. arguments, original];
        return await ReadAsync(directory, token, arguments);
    }

    internal static async Task<byte[]?> BaselineAsync(string directory, WorktreeChange change, string? baseCommit,
        CancellationToken token = default)
    {
        if (change.IsNew && change.OriginalPath is null) return [];
        var reference = IsCommitId(baseCommit) ? baseCommit! : "HEAD";
        var path = change.OriginalPath ?? change.Path;
        var git = GitWorktrees.FindGit() ?? throw new InvalidOperationException(L10n.Get("TaskFlow.GitMissing"));
        var result = await TaskProcesses.RunBytesAsync(git, directory, ["cat-file", "blob", reference + ":" + path],
            2 * 1024 * 1024, ReadTimeout, token);
        if (result.ExitCode != 0) throw new InvalidOperationException(L10n.Format("TaskFlow.GitError", result.Error.Trim()));
        return result.Output;
    }

    private static async Task<string> ReadAsync(string directory, CancellationToken token, params string[] arguments)
    {
        var result = await RunAsync(directory, arguments, true, 256 * 1024, ReadTimeout, token);
        RequireSuccess(result);
        return result.Output;
    }

    private static Task<TaskProcesses.CommandResult> RunAsync(string directory, string[] arguments, bool readOnly, int limit,
        TimeSpan timeout, CancellationToken token)
    {
        var git = GitWorktrees.FindGit() ?? throw new InvalidOperationException(L10n.Get("TaskFlow.GitMissing"));
        return TaskProcesses.RunAsync(git, directory, arguments, readOnly, limit, timeout, token);
    }

    private static void RequireSuccess(TaskProcesses.CommandResult result)
    {
        if (result.ExitCode != 0) throw new InvalidOperationException(L10n.Format("TaskFlow.GitError", result.Error.Trim()));
    }
}
