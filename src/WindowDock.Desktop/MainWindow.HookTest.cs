using Avalonia.Threading;

namespace WindowDock;

internal enum HookTestState
{
    WaitingForCommand, WaitingForAgent, CommandStarted, CallbackMissing, NoEvent, ExecutionFailed,
    NoPanel, WrongPanel, NotificationsOff, NotificationRejected, NotificationSent,
    ClickDeferred, TargetUnavailable, TargetOpened, TerminalTargetUnavailable
}

internal sealed class HookTestAttempt(HookProvider provider, string project, string? expectedPanelId, Guid? id)
{
    internal HookProvider Provider { get; } = provider;
    internal string Project { get; } = project;
    internal string? ExpectedPanelId { get; } = expectedPanelId;
    internal Guid? Id { get; } = id;
    internal long StartedUtc { get; } = DateTime.UtcNow.Ticks;
    internal long Deadline { get; set; } = Environment.TickCount64 + 120_000;
    internal bool EventReceived { get; set; }
    internal HookTestState State { get; set; } = id.HasValue ? HookTestState.WaitingForCommand : HookTestState.WaitingForAgent;
    internal RuntimePanel? Panel { get; set; }
    internal string Key { get; set; } = "";
    internal bool Waiting => State is HookTestState.WaitingForCommand or HookTestState.WaitingForAgent or HookTestState.CommandStarted;
    internal string Status => L10n.Get($"HookTest.{State}");
}

internal sealed partial class MainWindow
{
    internal HookTestAttempt? ActiveHookTest { get; private set; }
    internal event Action? HookTestChanged;

    internal void BeginHookTest(HookProvider provider, string project, string? expectedPanelId, Guid? id)
    {
        ActiveHookTest = new(provider, project, expectedPanelId, id);
        ShowHookTestStatus(ActiveHookTest);
    }

    private bool ReceiveDesktopAgentSignal(AgentSignal signal)
    {
        if (signal.TestId is not null) return ReceiveHookTestSignal(signal);
        if (signal.Status == "probe") return signal.Handle != 0 && signal.Handle == TryGetPlatformHandle()?.Handle;

        var accepted = Session.ReceiveAgentSignal(signal);
        if (ActiveHookTest is { Id: null, State: HookTestState.WaitingForAgent } test &&
            Environment.TickCount64 <= test.Deadline && signal.EventUtcTicks >= test.StartedUtc &&
            signal.Provider == test.Provider.Id && MatchesHookTestProject(test, signal.Directory))
        {
            var panel = Session.ResolveHookTestPanel(signal);
            // While observing real events, ignore other already identified panels in the same project.
            if (test.ExpectedPanelId is null || panel is null || panel.Id == test.ExpectedPanelId)
                ObserveHookTestCallback(test, signal, panel);
        }
        return accepted;
    }

    private bool ReceiveHookTestSignal(AgentSignal signal)
    {
        if (ActiveHookTest is not { Id: { } id } test || !string.Equals(signal.TestId, id.ToString("N"), StringComparison.Ordinal) ||
            signal.Status != "probe" || signal.Provider != test.Provider.Id || !MatchesHookTestProject(test, signal.Directory) ||
            Environment.TickCount64 > test.Deadline) return false;
        if (signal.TestStep == "started" && test.State == HookTestState.WaitingForCommand)
        {
            test.Deadline = Environment.TickCount64 + 12_000;
            SetHookTestState(test, HookTestState.CommandStarted);
        }
        else if (signal.TestStep == "callback" && test.State == HookTestState.CommandStarted)
            ObserveHookTestCallback(test, signal, Session.ResolveHookTestPanel(signal));
        else if (test.State == HookTestState.CommandStarted && signal.TestStep is "finished" or "failed")
            SetHookTestState(test, signal.TestStep == "finished" ? HookTestState.CallbackMissing : HookTestState.ExecutionFailed);
        else if (signal.TestStep is not ("finished" or "failed") || test.Waiting) return false;
        return true;
    }

    private static bool MatchesHookTestProject(HookTestAttempt test, string? directory)
    {
        if (AgentResume.SameDirectory(test.Project, directory)) return true;
        if (string.IsNullOrWhiteSpace(directory) || !Path.IsPathFullyQualified(directory)) return false;
        try
        {
            string prefix = Path.TrimEndingDirectorySeparator(test.Project);
            if (!Path.EndsInDirectorySeparator(prefix)) prefix += Path.DirectorySeparatorChar;
            return Path.GetFullPath(directory).StartsWith(prefix, StringComparison.OrdinalIgnoreCase);
        }
        catch (ArgumentException) { return false; }
        catch (NotSupportedException) { return false; }
    }

    private void ObserveHookTestCallback(HookTestAttempt test, AgentSignal signal, RuntimePanel? panel)
    {
        test.EventReceived = true;
        test.Panel = panel;
        test.Key = signal.SessionKey ?? "";
        if (panel is null) { SetHookTestState(test, HookTestState.NoPanel); return; }
        if (test.ExpectedPanelId is { } expected && panel.Id != expected)
        {
            SetHookTestState(test, HookTestState.WrongPanel);
            return;
        }
        if (!Session.Config.AgentNotifications)
        {
            SetHookTestState(test, HookTestState.NotificationsOff);
            return;
        }
        var sent = OperatingSystem.IsWindows() && nativeReady && Session.Backend is WindowsWindowBackend windows &&
            windows.NotifyAgent(L10n.Format("HookTest.Notification", panel.Caption),
                () => Dispatcher.UIThread.Post(() => OpenHookTestNotification(test)));
        SetHookTestState(test, sent ? HookTestState.NotificationSent : HookTestState.NotificationRejected);
    }

    private void OpenHookTestNotification(HookTestAttempt test)
    {
        if (closing || !ReferenceEquals(test, ActiveHookTest)) return;
        ActiveMenu?.Close();
        CloseAgentActivity();
        if (dialogDepth > 0) { SetHookTestState(test, HookTestState.ClickDeferred); return; }
        _ = UserActionAsync(async () =>
        {
            if (test.Panel is not { } panel || !Session.Panels.Contains(panel) || !Session.Backend.IsAlive(panel.Record))
            {
                SetHookTestState(test, HookTestState.TargetUnavailable);
                return;
            }
            try
            {
                var result = await ActivateAgentAsync(panel, test.Key, fromNotification: true);
                if (result == AgentActivation.WindowOnly) { SetHookTestState(test, HookTestState.TerminalTargetUnavailable); return; }
                await Dispatcher.UIThread.InvokeAsync(() => { }, DispatcherPriority.Background);
                var located = workspaceWindows.TryGetValue(panel.WorkspaceId, out var view)
                    ? OperatingSystem.IsWindows() && VirtualDesktops.OnCurrent(view.Handle)
                    : Session.SelectedWorkspace == panel.WorkspaceId;
                var active = Session.Config.Workspaces.FirstOrDefault(workspace => workspace.Id == panel.WorkspaceId) is { } workspace &&
                    Session.ActivePanel(workspace) == panel;
                SetHookTestState(test, result == AgentActivation.Exact && located && active && Session.Backend.IsAlive(panel.Record)
                    ? HookTestState.TargetOpened : HookTestState.TargetUnavailable);
            }
            catch (Exception exception) when (exception is IOException or TimeoutException or InvalidOperationException or
                System.ComponentModel.Win32Exception or UnauthorizedAccessException)
            {
                SetHookTestState(test, HookTestState.TerminalTargetUnavailable);
            }
        });
    }

    private void ResumeHookTestNotification()
    {
        if (dialogDepth == 0 && ActiveHookTest is { State: HookTestState.ClickDeferred } test)
            Dispatcher.UIThread.Post(() => OpenHookTestNotification(test));
    }

    private void PollHookTest()
    {
        if (ActiveHookTest is { Waiting: true } test && Environment.TickCount64 >= test.Deadline)
            SetHookTestState(test, test.State == HookTestState.CommandStarted ? HookTestState.CallbackMissing : HookTestState.NoEvent);
    }

    private void SetHookTestState(HookTestAttempt test, HookTestState state)
    {
        if (!ReferenceEquals(test, ActiveHookTest)) return;
        test.State = state;
        ShowHookTestStatus(test);
    }

    private void ShowHookTestStatus(HookTestAttempt test)
    {
        SetStatus(L10n.Format("HookTest.Status", test.Provider.Name, test.Status));
        HookTestChanged?.Invoke();
    }
}
