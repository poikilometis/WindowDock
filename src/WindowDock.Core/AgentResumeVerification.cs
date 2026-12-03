namespace WindowDock;

internal sealed record AgentResumeVerification(SavedAgentSession Expected, long StartedUtc, string? LaunchToken, long Deadline,
    bool IsResumeLaunch = false)
{
    internal RecoveryState? Check(AgentSignal signal, WindowRecord window, bool processIsUnique = true)
    {
        var openCodeLaunch = IsResumeLaunch && Expected.Provider == "opencode";
        var earliestEvent = openCodeLaunch ? StartedUtc - StartedUtc % TimeSpan.TicksPerMillisecond : StartedUtc;
        if (signal.TestId is not null || signal.Status == "probe" || signal.EventUtcTicks <= 0 || signal.EventUtcTicks < earliestEvent ||
            string.IsNullOrWhiteSpace(signal.SessionKey) ||
            signal.Provider != Expected.Provider || !AgentResume.SameDirectory(Expected.Directory, signal.Directory) ||
            AgentResume.ParseId(signal.Provider, signal.ConversationId) is not { } actual) return null;

        var owned = LaunchToken is not null ? LaunchToken == signal.AgentId :
            signal.ConsoleHandle != 0 && signal.ConsoleHandle == window.Handle ||
            processIsUnique && window.ProcessStartTicks > 0 && signal.ProcessChain?.Any(process =>
                process.Id == window.ProcessId && process.StartTicks == window.ProcessStartTicks) == true;
        if (!owned) return null;
        if (actual != AgentResume.ParseId(Expected.Provider, Expected.Id)) return RecoveryState.ResumeMismatch;
        if (Expected.CreatedUtcTicks > 0)
        {
            if (signal.ConversationCreatedUtcTicks <= 0) return null;
            if (signal.ConversationCreatedUtcTicks != Expected.CreatedUtcTicks) return RecoveryState.ResumeMismatch;
        }
        if (!openCodeLaunch) return RecoveryState.ResumeConfirmed;
        if (signal.ConversationCreatedUtcTicks <= 0) return null;
        // OpenCode can assign the requested ID to a new session if the original was deleted.
        return signal.ConversationCreatedUtcTicks < earliestEvent ? RecoveryState.ResumeConfirmed : RecoveryState.ResumeMismatch;
    }
}

internal sealed partial class WorkspaceSession
{
    private readonly Dictionary<string, AgentResumeVerification> conversationChecks = [];

    internal IReadOnlyList<SavedAgentSession> RecoveryConversations(SavedPanel saved) =>
        AgentResume.Sessions(Config.Projects.FirstOrDefault(project => project.Id == saved.ProjectId)?.Commands
            .FirstOrDefault(command => command.Id == saved.CommandId), saved);

    private void ObserveReattachedConversation(SavedPanel saved, RuntimePanel panel, RecoveryState attached, string? launcher = null)
    {
        var command = Config.Projects.FirstOrDefault(project => project.Id == saved.ProjectId)?.Commands
            .FirstOrDefault(item => item.Id == saved.CommandId);
        if (!AgentResume.HasSavedConversation(command, saved)) { RecordRecovery(saved, attached, launcher); return; }
        var sessions = AgentResume.Sessions(command, saved, command?.ResumeSessionKey);
        if (sessions.Length == 1)
        {
            var original = saved.Handle == panel.Record.Handle && saved.ProcessId == panel.Record.ProcessId &&
                saved.ProcessStartTicks > 0 && saved.ProcessStartTicks == panel.Record.ProcessStartTicks;
            BeginConversationCheck(saved, panel, sessions[0], panel.Record.ProcessStartTicks,
                original && !string.IsNullOrWhiteSpace(saved.AgentId) ? saved.AgentId : null);
        }
        else
            RecordRecovery(saved, RecoveryState.ResumeSelectionNeeded, RecoveryLauncher(saved));
    }

    private void BeginConversationCheck(SavedPanel saved, RuntimePanel panel, SavedAgentSession expected, long startedUtc, string? token,
        bool isResumeLaunch = false)
    {
        var attempt = new AgentResumeVerification(expected, startedUtc, token, Environment.TickCount64 + 45_000, isResumeLaunch);
        conversationChecks[panel.Id] = attempt;
        RecordRecovery(saved, RecoveryState.ResumeWaiting, RecoveryLauncher(saved));
        foreach (var signal in HookSessions.Values.Select(entry => entry.Signal)
                     .Where(signal => signal.Provider == expected.Provider).OrderBy(signal => signal.EventUtcTicks))
            if (VerifyAgentResume(panel, signal)) break;
    }

    private bool VerifyAgentResume(RuntimePanel panel, AgentSignal signal)
    {
        if (!conversationChecks.TryGetValue(panel.Id, out var attempt)) return true;
        var matchesProcess = attempt.LaunchToken is null && signal.ConsoleHandle != panel.Record.Handle &&
            signal.ProcessChain?.Any(process => process is not null && process.Id == panel.Record.ProcessId &&
                process.StartTicks == panel.Record.ProcessStartTicks) == true && HasUniqueAgentProcessWindow(panel);
        if (attempt.Check(signal, panel.Record, matchesProcess) is not { } result) return false;
        if (recoveryReports.TryGetValue(panel.Id, out var report))
            RecordRecovery(report.Saved, result, report.Launcher);
        if (result != RecoveryState.ResumeConfirmed) return false;
        conversationChecks.Remove(panel.Id);
        return true;
    }

    private void PollConversationChecks()
    {
        foreach (var (id, attempt) in conversationChecks.ToArray())
        {
            if (Environment.TickCount64 < attempt.Deadline && Panels.Any(panel => panel.Id == id)) continue;
            if (recoveryReports.TryGetValue(id, out var report) && report.State == RecoveryState.ResumeWaiting)
                RecordRecovery(report.Saved, RecoveryState.ResumeUnconfirmed, report.Launcher);
            if (!Panels.Any(panel => panel.Id == id)) conversationChecks.Remove(id);
        }
    }

    internal bool CanOpenConversation(RuntimePanel panel, string key) =>
        (!conversationChecks.TryGetValue(panel.Id, out var attempt) || attempt.Expected.Key != key) &&
        !(recoveryReports.TryGetValue(panel.Id, out var report) && report.State == RecoveryState.ResumeSelectionNeeded &&
            report.Saved.HookSessions?.Contains(key) == true);
}
