using System.ComponentModel;
using System.Diagnostics;

namespace WindowDock;

internal static class TaskDiffEditor
{
    private const string DirectoryPrefix = "WindowDock-task-review-";

    internal static async Task OpenAsync(string worktree, WorktreeChange change, string? baseline, CancellationToken token)
    {
        var workingFile = TaskGit.WorkingPath(worktree, change.Path);
        token.ThrowIfCancellationRequested();
        if (change.IsUntracked && !File.Exists(workingFile) && !TaskGit.IsLink(workingFile))
            throw new FileNotFoundException(L10n.Get("TaskFlow.FileMissing"));

        RemoveOldComparisons();
        var temp = Directory.CreateDirectory(Path.Combine(Path.GetTempPath(), DirectoryPrefix + Guid.NewGuid().ToString("N")));
        var opened = false;
        try
        {
            var code = FindCode();
            if (code is not null && (change.IsDeleted || !Directory.Exists(workingFile) && !TaskGit.IsLink(workingFile)))
            {
                byte[]? previous;
                try { previous = await TaskGit.BaselineAsync(worktree, change, baseline, token).ConfigureAwait(false); }
                catch (InvalidOperationException) { previous = null; }
                if (previous is not null)
                {
                    var extension = Path.GetExtension(workingFile);
                    if (extension.Length > 20) extension = "";
                    var before = Path.Combine(temp.FullName, "before" + extension);
                    await File.WriteAllBytesAsync(before, previous, token).ConfigureAwait(false);
                    var after = TaskGit.WorkingPath(worktree, change.Path);
                    if (change.IsDeleted || !File.Exists(after))
                    {
                        after = Path.Combine(temp.FullName, "after" + extension);
                        await File.WriteAllBytesAsync(after, [], token).ConfigureAwait(false);
                    }
                    if (!TaskGit.IsLink(after))
                    {
                        token.ThrowIfCancellationRequested();
                        try
                        {
                            Start(code, "--diff", before, after);
                            opened = true;
                            return;
                        }
                        catch (Win32Exception) { }
                    }
                }
            }

            var patch = await TaskGit.DiffAsync(worktree, change, baseline, token, complete: true).ConfigureAwait(false);
            var path = Path.Combine(temp.FullName, "review.patch");
            await File.WriteAllTextAsync(path, patch, token).ConfigureAwait(false);
            token.ThrowIfCancellationRequested();
            Start(Path.Combine(Environment.SystemDirectory, "notepad.exe"), path);
            opened = true;
        }
        finally
        {
            if (!opened) RemoveComparison(temp);
        }
    }

    private static void Start(string executable, params string[] arguments)
    {
        var start = new ProcessStartInfo(executable) { UseShellExecute = false };
        TaskProcesses.RemoveUnusedServiceCredentials(start);
        foreach (var argument in arguments) start.ArgumentList.Add(argument);
        using var process = Process.Start(start) ?? throw new IOException(L10n.Get("TaskFlow.CannotStartTool"));
    }

    private static string? FindCode()
    {
        if (TaskProcesses.FindExecutable("Code") is { } executable) return executable;
        foreach (var entry in (Environment.GetEnvironmentVariable("PATH") ?? "").Split(Path.PathSeparator))
        {
            var directory = Path.TrimEndingDirectorySeparator(entry.Trim().Trim('"'));
            if (!Path.IsPathFullyQualified(directory) || !File.Exists(Path.Combine(directory, "code.cmd"))) continue;
            if (Path.GetDirectoryName(directory) is { } parent && File.Exists(Path.Combine(parent, "Code.exe")))
                return Path.Combine(parent, "Code.exe");
        }
        string[] installs =
        [
            Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData), "Programs"),
            Environment.GetFolderPath(Environment.SpecialFolder.ProgramFiles),
            Environment.GetFolderPath(Environment.SpecialFolder.ProgramFilesX86)
        ];
        return installs.Where(Path.IsPathFullyQualified)
            .Select(root => Path.Combine(root, "Microsoft VS Code", "Code.exe")).FirstOrDefault(File.Exists);
    }

    private static void RemoveOldComparisons()
    {
        try
        {
            var cutoff = DateTime.UtcNow.AddDays(-1);
            foreach (var directory in new DirectoryInfo(Path.GetTempPath()).EnumerateDirectories(DirectoryPrefix + "*"))
                if (directory.Name.StartsWith(DirectoryPrefix, StringComparison.Ordinal) &&
                    Guid.TryParseExact(directory.Name.AsSpan(DirectoryPrefix.Length), "N", out _) &&
                    directory.LastWriteTimeUtc < cutoff) RemoveComparison(directory);
        }
        catch (Exception exception) when (exception is IOException or UnauthorizedAccessException) { }
    }

    private static void RemoveComparison(DirectoryInfo directory)
    {
        try
        {
            if (directory.Attributes.HasFlag(FileAttributes.ReparsePoint)) return;
            foreach (var file in directory.EnumerateFiles())
            {
                var name = Path.GetFileNameWithoutExtension(file.Name);
                if ((name is "before" or "after" || file.Name == "review.patch") &&
                    !file.Attributes.HasFlag(FileAttributes.ReparsePoint)) file.Delete();
            }
            directory.Delete();
        }
        catch (Exception exception) when (exception is IOException or UnauthorizedAccessException) { }
    }
}
