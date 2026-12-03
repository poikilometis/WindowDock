using System.Diagnostics;
using System.Runtime.Versioning;
using System.Text;
using System.Text.Json;
using static WindowDock.DesktopSelfTest;

namespace WindowDock;

[SupportedOSPlatform("windows")]
internal static class DesktopHookVerificationTests
{
    internal static async Task RunAsync(MainWindow main, RuntimePanel panel)
    {
        var root = Path.Combine(Store.DirectoryPath, "hook-test-project");
        Directory.CreateDirectory(root);
        var session = main.Session;
        var backend = (WindowsWindowBackend)session.Backend;
        var enabled = session.Config.AgentNotifications;
        var completion = session.Config.NotifyOnCompletion;
        var foregroundDenied = false;
        List<uint> notifications = [];
        main.SetAgentNotifications(false, false);
        backend.TestTrayOperation = (uint operation, ref WindowsAttentionTray.NotificationData data) =>
        {
            if (operation == 1 && data.Info.Length > 0) notifications.Add(data.Id);
            return true;
        };
        try
        {
            main.SetAgentNotifications(true, false);
            var oldSessions = session.HookSessions.Count;
            foreach (var provider in HookProvider.All)
            {
                HookInstaller.Install(root, [provider], RuntimePaths.Executable);
                var id = Guid.NewGuid();
                main.BeginHookTest(provider, root, panel.Id, id);
                var wrong = await AgentBridge.SendSignalAsync(new()
                {
                    Status = "probe", Provider = provider.Id, Directory = root, TestId = Guid.NewGuid().ToString("N"), TestStep = "started"
                });
                Check(wrong == 4 && main.ActiveHookTest?.State == HookTestState.WaitingForCommand, "An unrelated test ID changed the open diagnostic.");
                var start = Worker(RuntimePaths.Executable, panel.AgentId);
                foreach (var argument in new[] { "--test-agent-hook", provider.Id, root, id.ToString("N") })
                    start.ArgumentList.Add(argument);
                var previous = notifications.Count;
                await InvokeAsync(start);
                Check(main.ActiveHookTest is { State: HookTestState.NotificationSent, EventReceived: true } test &&
                    test.Panel == panel && notifications.Count == previous + 1 && session.HookSessions.Count == oldSessions,
                    $"The installed {provider.Id} hook did not reach the exact panel and a test notification without altering the real session list. {main.ActiveHookTest?.State}");
                await ClickAsync();
            }

            var actual = HookProvider.Find("codex");
            main.BeginHookTest(actual, root, panel.Id, id: null);
            var verified = HookVerification.ConfiguredCommand(actual, root, RuntimePaths.Executable);
            var shell = Worker(Path.Combine(Environment.SystemDirectory, "WindowsPowerShell", "v1.0", "powershell.exe"), panel.AgentId);
            shell.Arguments = verified["powershell.exe ".Length..];
            shell.RedirectStandardInput = true;
            shell.StandardInputEncoding = new UTF8Encoding(false);
            var key = Guid.NewGuid().ToString("N");
            await InvokeAsync(shell, JsonSerializer.Serialize(new { session_id = key, cwd = root, hook_event_name = HookVerification.EventName }));
            Check(main.ActiveHookTest is { State: HookTestState.NotificationSent, EventReceived: true } observed &&
                observed.Key == HookPayload.SessionKey(actual.Id, key) && observed.Panel == panel,
                "A configured live hook callback did not verify the real agent session key.");
            await ClickAsync();
            Pass("Installed adapter callbacks verify terminal-to-notification delivery and click routing. Real-event observation retains the provider session key." +
                (foregroundDenied ? " Synthetic clicks that Windows denied foreground access were reported as unavailable." : ""));
        }
        finally
        {
            main.SetAgentNotifications(false, false);
            backend.TestTrayOperation = null;
            main.SetAgentNotifications(enabled, completion);
        }

        async Task ClickAsync()
        {
            var handle = main.TryGetPlatformHandle()!.Handle;
            Native.SendMessageTimeout(handle, WindowsAttentionTray.CallbackMessage, 0,
                (nint)((notifications[^1] << 16) | WindowsAttentionTray.BalloonUserClick), 2, 1_000, out _);
            for (var step = 0; step < 20 && main.ActiveHookTest?.State == HookTestState.NotificationSent; step++)
                await Task.Delay(50);
            var foreground = Native.GetForegroundWindow();
            var focus = Native.ForegroundFocus();
            var expected = panel.Record.Hwnd;
            var thread = Native.GetWindowThreadProcessId(expected, out _);
            var gui = new Native.GuiThreadInfo { Size = System.Runtime.InteropServices.Marshal.SizeOf<Native.GuiThreadInfo>() };
            var hasThreadInfo = Native.GetGUIThreadInfo(thread, ref gui);
            // SendMessage is not a shell user gesture and cannot take foreground from another application.
            var denied = main.ActiveHookTest?.State == HookTestState.TargetUnavailable && foreground != 0 && foreground != expected &&
                foreground != Native.GetWindow(expected, 4) && focus != expected && !Native.IsChild(expected, focus) &&
                hasThreadInfo && gui.Active == expected && (gui.Focus == expected || Native.IsChild(expected, gui.Focus));
            foregroundDenied |= denied;
            Check((main.ActiveHookTest?.State == HookTestState.TargetOpened || denied) &&
                session.SelectedWorkspace == panel.WorkspaceId && session.ActivePanel(session.Current) == panel,
                $"Notification activation state {main.ActiveHookTest?.State}, foreground {foreground:X} ({Native.ClassName(foreground)}), " +
                $"keyboard focus {focus:X}, expected {expected:X}, owner {Native.GetWindow(expected, 4):X}, " +
                $"target thread info {hasThreadInfo}, active {gui.Active:X}, focus {gui.Focus:X}, " +
                $"workspace matched {session.SelectedWorkspace == panel.WorkspaceId}, panel matched {session.ActivePanel(session.Current) == panel}.");
        }
    }

    private static ProcessStartInfo Worker(string fileName, string agentId)
    {
        var start = new ProcessStartInfo(fileName)
        {
            UseShellExecute = false, CreateNoWindow = true, RedirectStandardOutput = true, RedirectStandardError = true
        };
        start.Environment["WINDOWDOCK_AGENT_ID"] = agentId;
        return start;
    }

    private static async Task InvokeAsync(ProcessStartInfo start, string? payload = null)
    {
        using var process = Process.Start(start) ?? throw new InvalidOperationException("Hook test process did not start.");
        var output = process.StandardOutput.ReadToEndAsync();
        var error = process.StandardError.ReadToEndAsync();
        if (payload is not null)
        {
            await process.StandardInput.WriteAsync(payload);
            process.StandardInput.Close();
        }
        try { await process.WaitForExitAsync().WaitAsync(TimeSpan.FromSeconds(15)); }
        finally { if (!process.HasExited) process.Kill(entireProcessTree: true); }
        Check(process.ExitCode == 0, "Integration test process failed: " + await output + " " + await error);
    }
}
