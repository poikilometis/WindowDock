using System.Diagnostics;
using System.Text;
using System.Text.Json;

namespace WindowDock;

internal static class HookTestCommand
{
    internal static async Task<int> RunAsync(string providerId, string root, string correlation)
    {
        if (HookProvider.Find(providerId) is not { } provider || !Guid.TryParseExact(correlation, "N", out var id) || id == Guid.Empty)
            return 2;

        Task<int> Stage(string step) => AgentBridge.SendSignalAsync(new()
        {
            Status = "probe", Provider = providerId, Directory = root, TestId = correlation, TestStep = step
        });

        if (await Stage("started") != 0)
        {
            Console.WriteLine(L10n.Get("HookTest.CannotConnect"));
            return 3;
        }

        try
        {
            var command = HookVerification.ConfiguredCommand(provider, root, RuntimePaths.Executable);
            var shell = Path.Combine(Environment.SystemDirectory, "WindowsPowerShell", "v1.0", "powershell.exe");
            var start = new ProcessStartInfo(shell, command["powershell.exe ".Length..])
            {
                UseShellExecute = false, CreateNoWindow = true,
                RedirectStandardInput = true, RedirectStandardOutput = true, RedirectStandardError = true,
                StandardInputEncoding = new UTF8Encoding(false)
            };
            start.Environment[AgentBridge.ProfileVariable] = Store.DirectoryPath;
            using var process = Process.Start(start) ?? throw new InvalidOperationException(L10n.Get("HookTest.ExecutionFailed"));
            using var timeout = new CancellationTokenSource(TimeSpan.FromSeconds(7));
            var output = process.StandardOutput.ReadToEndAsync(timeout.Token);
            var errors = process.StandardError.ReadToEndAsync(timeout.Token);
            try
            {
                await process.StandardInput.WriteAsync(JsonSerializer.Serialize(new
                {
                    hook_event_name = provider.StartEvent,
                    session_id = HookVerification.SessionPrefix + correlation,
                    cwd = root,
                    windowdock_test_id = correlation
                }).AsMemory(), timeout.Token);
                process.StandardInput.Close();
                await process.WaitForExitAsync(timeout.Token);
                await errors;
                if (process.ExitCode != 0 || (await output).Trim() != "{}")
                    throw new InvalidOperationException(L10n.Get("HookTest.ExecutionFailed"));
            }
            finally
            {
                try { if (!process.HasExited) process.Kill(entireProcessTree: true); }
                catch (InvalidOperationException) { }
            }
            await Stage("finished");
            Console.WriteLine(L10n.Get("HookTest.ReadResult"));
            return 0;
        }
        catch (Exception exception) when (exception is IOException or InvalidOperationException or UnauthorizedAccessException or
            FormatException or ArgumentException or System.ComponentModel.Win32Exception or OperationCanceledException)
        {
            await Stage("failed");
            Console.WriteLine(L10n.Get("HookTest.ExecutionFailed"));
            return 4;
        }
    }
}
