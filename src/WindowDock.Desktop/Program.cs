using System.Diagnostics;
using System.Text;
using Avalonia;

namespace WindowDock;

internal static class Program
{
    [STAThread]
    public static int Main(string[] args)
    {
        if (args is ["--apply-update"] && OperatingSystem.IsWindows()) return PortableUpdate.Apply();
        if (args is ["--version"]) { Console.WriteLine(RuntimePaths.ProductVersion); return 0; }
        if (args is ["--console-wheel-worker", var owner])
            return OperatingSystem.IsWindows() && long.TryParse(owner, out var handle) ? ConsoleHoverInput.RunWorker((nint)handle) : 2;
        if (OperatingSystem.IsWindows() && args is ["--console-history", var targetWindow, var targetProcess, var targetStarted] &&
            long.TryParse(targetWindow, out var historyWindow) && int.TryParse(targetProcess, out var historyProcess) &&
            long.TryParse(targetStarted, out var historyStarted))
            return ConsoleHoverInput.ReadHistory((nint)historyWindow, historyProcess, historyStarted);
        if (OperatingSystem.IsWindows() && args is ["--test-console-wheel", var title, var resultPath])
            return DesktopConsoleWheelTest.ReadWheel(title, resultPath);
        IsSelfTest = args.FirstOrDefault() == "--self-test";
        if (args.FirstOrDefault() == "--perf-test" && args.Length > 1) PerformanceReport = Path.GetFullPath(args[1]);
        var languageOption = Array.IndexOf(args, "--language");
        ExplicitLanguage = languageOption >= 0 && languageOption + 1 < args.Length ? args[languageOption + 1] : null;
        var language = languageOption >= 0 && languageOption + 1 < args.Length ? args[languageOption + 1] : Environment.GetEnvironmentVariable("WINDOWDOCK_LANGUAGE");
        L10n.Initialize(language ?? (IsSelfTest ? "ru" : null));
        Store.DirectoryPath = DataDirectory(args);
        if (IsSelfTest || PerformanceReport is not null)
            Environment.SetEnvironmentVariable(AgentBridge.ProfileVariable, Store.DirectoryPath);
        if (args.Length == 2 && args[0] == "--catalog-report" && OperatingSystem.IsWindows()) { WindowsWindowBackend.WriteCatalogReport(args[1]); return 0; }
        if (args.Length == 4 && args[0] == "--guard")
        {
            if (OperatingSystem.IsWindows() && int.TryParse(args[1], out var pid) && long.TryParse(args[2], out var ticks))
            {
                Store.DirectoryPath = Path.GetDirectoryName(Path.GetFullPath(args[3]))!;
                WindowsWindowBackend.Guard(pid, ticks, args[3]);
            }
            return 0;
        }
        if (args.Length == 4 && args[0] == "--crash-probe" && long.TryParse(args[2], out var target) && int.TryParse(args[3], out var targetPid))
        {
            CrashTarget = target; CrashTargetPid = targetPid; CrashDirectory = Store.DirectoryPath = Path.GetFullPath(args[1]);
            Directory.CreateDirectory(CrashDirectory); return BuildAvaloniaApp().StartWithClassicDesktopLifetime(args);
        }
        if (args.FirstOrDefault() == "--agent-status")
        {
            // Previous portable update workers probed the restarted HWND without passing its profile.
            if (OperatingSystem.IsWindows() &&
                LegacyUpdateProbe.TryReadWindow(args, Environment.GetEnvironmentVariable(AgentBridge.ProfileVariable), out var probeWindow) &&
                PortableUpdate.InProgress() &&
                LegacyUpdateProbe.IsReady(probeWindow, WindowsImages.Path((uint)Environment.ProcessId) ?? RuntimePaths.Executable)) return 0;
            return AgentBridge.SendAsync(args).GetAwaiter().GetResult();
        }
        if (args is ["--mcp"] or ["--mcp", "--data-dir", _]) return WorkspaceMcp.RunAsync().GetAwaiter().GetResult();
        if (OperatingSystem.IsWindows() && args.FirstOrDefault() == "--test-agent-hook" &&
            (args.Length == 4 || args.Length == 6 && args[4] == "--data-dir"))
            return HookTestCommand.RunAsync(args[1], args[2], args[3]).GetAwaiter().GetResult();
        if (args.FirstOrDefault() == "--agent-hook") return RunHookAsync(args).GetAwaiter().GetResult();
        if (args.FirstOrDefault() == "--hover-probe" && args.Length == 2) { HoverProbeDirectory = Path.GetFullPath(args[1]); Directory.CreateDirectory(HoverProbeDirectory); return BuildAvaloniaApp().StartWithClassicDesktopLifetime(args); }
        if (args.FirstOrDefault() == "--test-window") { TestSubjectToken = args.ElementAtOrDefault(1) ?? "fixture"; return BuildAvaloniaApp().StartWithClassicDesktopLifetime(args); }
        if (OperatingSystem.IsWindows() && PortableUpdate.InProgress())
        {
            if (!args.Contains("--update-restart")) return 0;
            IsUpdateRestart = true;
        }
        Directory.CreateDirectory(Store.DirectoryPath);
        int exit;
        using (var instance = new Mutex(true, (OperatingSystem.IsWindows() ? @"Local\" : "") + AgentBridge.InstanceName, out var created))
        {
            if (!created) return 0;
            if (OperatingSystem.IsWindows()) WindowsWindowBackend.RecoverOrphans();
            ApplyProfileReset();
            exit = BuildAvaloniaApp().StartWithClassicDesktopLifetime(args);
        }
        if (RestartForProfileReset) return RestartProfile();
        return exit;
    }
    internal static bool RestartForProfileReset { get; set; }
    internal static bool IsUpdateRestart { get; private set; }
    internal static bool ProfileResetFailed { get; private set; }
    internal static string? ProfileResetStatus { get; private set; }

    private static void ApplyProfileReset()
    {
        try
        {
            if (ProfileResetStore.ApplyPending() != ProfileResetOptions.None)
                ProfileResetStatus = L10n.Get("ProfileReset.Restarted");
        }
        catch (Exception exception) when (exception is IOException or InvalidDataException or UnauthorizedAccessException or
            InvalidOperationException or ArgumentException or System.Runtime.Serialization.SerializationException)
        {
            ProfileResetFailed = true;
            ProfileResetStatus = L10n.Format("ProfileReset.ApplyFailed", exception.Message);
            Store.Log(ProfileResetStatus);
        }
    }

    private static int RestartProfile()
    {
        try
        {
            var start = new ProcessStartInfo(RuntimePaths.Executable) { UseShellExecute = false };
            if (Path.GetFileNameWithoutExtension(start.FileName).Equals("dotnet", StringComparison.OrdinalIgnoreCase))
                start.ArgumentList.Add(typeof(Program).Assembly.Location);
            start.ArgumentList.Add("--data-dir");
            start.ArgumentList.Add(Store.DirectoryPath);
            if (ExplicitLanguage is { } language)
            {
                start.ArgumentList.Add("--language");
                start.ArgumentList.Add(language);
            }
            using var next = Process.Start(start) ?? throw new InvalidOperationException(L10n.Format("WorkspaceSession.CouldNotStart", "WindowDock"));
            return 0;
        }
        catch (Exception exception) when (exception is InvalidOperationException or IOException or System.ComponentModel.Win32Exception)
        {
            Store.Log(L10n.Format("ProfileReset.RestartFailed", exception.Message));
            return 1;
        }
    }
    internal static long CrashTarget { get; private set; }
    internal static int CrashTargetPid { get; private set; }
    internal static string? CrashDirectory { get; private set; }
    internal static string? HoverProbeDirectory { get; private set; }
    internal static string? PerformanceReport { get; private set; }
    internal static bool IsSelfTest { get; private set; }
    internal static string? ExplicitLanguage { get; private set; }
    internal static string? TestSubjectToken { get; private set; }
    internal static AppBuilder BuildAvaloniaApp()
    {
        var builder = AppBuilder.Configure<App>().UsePlatformDetect().LogToTrace();
        return IsSelfTest || PerformanceReport is not null || TestSubjectToken is not null || CrashTarget != 0 ? builder.With(new Win32PlatformOptions { RenderingMode = [Win32RenderingMode.Software] }) : builder;
    }
    private static string DataDirectory(string[] args)
    {
        if (IsSelfTest || PerformanceReport is not null) return Path.Combine(Environment.CurrentDirectory, "artifacts", "modern-ui-data-" + Guid.NewGuid().ToString("N"));
        var option = Array.IndexOf(args, "--data-dir");
        if (option >= 0 && option + 1 < args.Length) return Path.GetFullPath(args[option + 1]);
        var explicitDirectory = Environment.GetEnvironmentVariable(AgentBridge.ProfileVariable);
        if (!string.IsNullOrWhiteSpace(explicitDirectory)) return Path.GetFullPath(explicitDirectory);
        // Only build output under src uses the developer profile. A portable build
        // extracted below the repository must still get its own adjacent data folder.
        for (var directory = new DirectoryInfo(AppContext.BaseDirectory); directory is not null; directory = directory.Parent)
            if (File.Exists(Path.Combine(directory.FullName, "WindowDock.sln")))
            {
                var relative = Path.GetRelativePath(directory.FullName, AppContext.BaseDirectory).Replace('\\', '/');
                if (relative.StartsWith("src/WindowDock.Desktop/bin/", StringComparison.OrdinalIgnoreCase))
                    return Path.Combine(directory.FullName, "data");
                break;
            }
        return Path.Combine(AppContext.BaseDirectory, "data");
    }
    private static async Task<int> RunHookAsync(string[] args)
    {
        try
        {
            var provider = HookProvider.Find(args.ElementAtOrDefault(1)); if (provider is null) return 0;
            var fallback = ""; long ticks = 0;
            for (var index = 2; index + 1 < args.Length; index += 2)
                if (args[index] == "--event") fallback = args[index + 1]; else if (args[index] == "--event-ticks") long.TryParse(args[index + 1], out ticks);
            using var timeout = new CancellationTokenSource(TimeSpan.FromMilliseconds(1200));
            using var reader = new StreamReader(Console.OpenStandardInput(), new UTF8Encoding(false), true);
            char[] buffer = new char[4096]; var input = new StringBuilder(); int count;
            while ((count = await reader.ReadAsync(buffer.AsMemory(), timeout.Token)) > 0)
            { if (input.Length + count > AgentBridge.MaximumHookCharacters) return 0; input.Append(buffer, 0, count); }
            var payload = input.ToString();
            if (string.IsNullOrWhiteSpace(payload)) return 0;
            var now = DateTime.UtcNow;
            if (!AgentBridge.ValidEventTicks(ticks, now)) return 0;
            if (ticks == 0) ticks = now.Ticks;
            var parents = OperatingSystem.IsWindows() ? WindowsProcessInfo.Parents(Environment.ProcessId).ToList() : [];
            var console = OperatingSystem.IsWindows() ? WindowsProcessInfo.ConsoleHandle(parents) : 0;
            var signal = HookPayload.Parse(provider, fallback, payload, Environment.GetEnvironmentVariable("WINDOWDOCK_AGENT_ID"), parents, console, ticks);
            if (signal is not null) await AgentBridge.DeliverHookAsync(signal);
        }
        catch { /* Observational notifications must never interrupt an agent's turn. */ }
        return 0;
    }
}
