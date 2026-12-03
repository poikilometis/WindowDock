using System.Diagnostics;
using System.Text;

namespace WindowDock;

internal static class TaskProcesses
{
    internal sealed record CommandResult(int ExitCode, string Output, string Error);
    internal static string? FindExecutable(string name)
    {
        var program = OperatingSystem.IsWindows() ? name + ".exe" : name;
        return (Environment.GetEnvironmentVariable("PATH") ?? "").Split(Path.PathSeparator)
            .Select(item => item.Trim().Trim('"')).Where(Path.IsPathFullyQualified)
            .Select(item => Path.Combine(item, program)).FirstOrDefault(File.Exists);
    }

    internal static async Task<CommandResult> RunAsync(string executable, string directory, IEnumerable<string> arguments,
        bool readOnly, int outputLimit, TimeSpan timeout, CancellationToken cancellationToken = default)
    {
        var result = await RunAsync(executable, directory, arguments, readOnly, timeout,
            (process, token) => ReadAsync(process.StandardOutput, outputLimit, token), cancellationToken).ConfigureAwait(false);
        return new(result.ExitCode, result.Output, result.Error);
    }

    internal static Task<(int ExitCode, byte[]? Output, string Error)> RunBytesAsync(string executable, string directory,
        IEnumerable<string> arguments, int outputLimit, TimeSpan timeout, CancellationToken cancellationToken) =>
        RunAsync(executable, directory, arguments, true, timeout,
            (process, token) => ReadBytesAsync(process.StandardOutput.BaseStream, outputLimit, token), cancellationToken);

    private static async Task<(int ExitCode, T Output, string Error)> RunAsync<T>(string executable, string directory,
        IEnumerable<string> arguments, bool readOnly, TimeSpan timeout, Func<Process, CancellationToken, Task<T>> readOutput,
        CancellationToken cancellationToken)
    {
        var start = new ProcessStartInfo(executable)
        {
            WorkingDirectory = directory, UseShellExecute = false, CreateNoWindow = true,
            RedirectStandardOutput = true, RedirectStandardError = true, StandardOutputEncoding = Encoding.UTF8,
            StandardErrorEncoding = Encoding.UTF8
        };
        foreach (var argument in arguments) start.ArgumentList.Add(argument);
        foreach (var variable in new[] { "GIT_DIR", "GIT_WORK_TREE", "GIT_COMMON_DIR" }) start.Environment.Remove(variable);
        start.Environment["GH_PROMPT_DISABLED"] = "1";
        start.Environment["GIT_TERMINAL_PROMPT"] = "0";
        if (readOnly) start.Environment["GIT_OPTIONAL_LOCKS"] = "0";
        using var limit = CancellationTokenSource.CreateLinkedTokenSource(cancellationToken);
        limit.CancelAfter(timeout);
        using var process = Process.Start(start) ?? throw new IOException(L10n.Get("TaskFlow.CannotStartTool"));
        try
        {
            var output = readOutput(process, limit.Token);
            var error = ReadAsync(process.StandardError, 4096, limit.Token);
            await Task.WhenAll(output, error, process.WaitForExitAsync(limit.Token)).ConfigureAwait(false);
            return (process.ExitCode, await output.ConfigureAwait(false), await error.ConfigureAwait(false));
        }
        catch (OperationCanceledException) when (!cancellationToken.IsCancellationRequested)
        {
            throw new TimeoutException(L10n.Get("TaskFlow.ToolTimeout"));
        }
        finally
        {
            try { if (!process.HasExited) process.Kill(entireProcessTree: true); }
            catch (Exception exception) when (exception is InvalidOperationException or System.ComponentModel.Win32Exception) { }
        }
    }

    private static async Task<string> ReadAsync(StreamReader stream, int maximum, CancellationToken token)
    {
        var result = new StringBuilder(Math.Min(maximum, 4096));
        var buffer = new char[4096];
        int read;
        while ((read = await stream.ReadAsync(buffer.AsMemory(), token).ConfigureAwait(false)) > 0)
        {
            var kept = Math.Min(read, maximum - result.Length);
            if (kept > 0) result.Append(buffer, 0, kept);
        }
        return result.ToString();
    }

    private static async Task<byte[]?> ReadBytesAsync(Stream stream, int maximum, CancellationToken token)
    {
        using var result = new MemoryStream();
        var buffer = new byte[8192];
        var overflow = false;
        int read;
        while ((read = await stream.ReadAsync(buffer.AsMemory(), token).ConfigureAwait(false)) > 0)
        {
            if (read > maximum - result.Length) overflow = true;
            if (!overflow) result.Write(buffer, 0, read);
        }
        return overflow ? null : result.ToArray();
    }
}
