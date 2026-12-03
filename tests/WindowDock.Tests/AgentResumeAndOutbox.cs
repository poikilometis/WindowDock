using WindowDock;

namespace WindowDock.Tests;

internal static partial class Program
{
    private static async Task AgentResumeAndOutboxAsync()
    {
        var oldProfile = Store.DirectoryPath;
        var profile = Path.Combine(root, "resume-outbox-profile");
        var directory = Path.Combine(root, "private-agent-worktree");
        var backend = new FakeBackend();
        var candidate = Candidate(719, "Agent restore fixture");
        backend.Candidates.Add(candidate);
        var id = Guid.NewGuid().ToString("D");
        var savedSession = new SavedAgentSession
        {
            Provider = "codex", Id = id, Directory = directory, Key = HookPayload.SessionKey("codex", id)
        };
        var saved = new SavedPanel { AgentSessions = [savedSession], HookSessions = [savedSession.Key] };
        var command = ProjectCommand.Create();
        command.Executable = "private-launcher.exe";
        command.Arguments = "private codex";
        command.ResumeArguments = "private codex resume {sessionId}";
        command.Directory = directory;
        Check(AgentResume.Plan(command, saved, true) is { } plan && plan.Arguments == "private codex resume " + id &&
            !plan.Generated && plan.Session.Key == savedSession.Key, "Resume altered the user's launcher and argument template.");
        command.ResumeArguments = "private codex";
        var rejected = false;
        try { AgentResume.Plan(command, saved, true); }
        catch (InvalidOperationException) { rejected = true; }
        Check(rejected, "Resume accepted a launcher that omitted the conversation ID.");
        Check(AgentResume.Plan(command, saved, false) is null && AgentResume.Arguments(command, saved, false) == "private codex" &&
            AgentResume.ParseId("opencode", "ses_a18bE") == "ses_a18bE" && AgentResume.ParseId("opencode", "ses_bad arg") is null,
            "Fresh launches and OpenCode identifiers were not validated separately.");
        var openCode = ProjectCommand.Create();
        openCode.Executable = "opencode.exe";
        openCode.Arguments = "--standalone";
        openCode.Directory = directory;
        var openCodeSaved = new SavedPanel { AgentSessions = [new()
        {
            Provider = "opencode", Id = "ses_a18bE", Key = HookPayload.SessionKey("opencode", "ses_a18bE"), Directory = directory
        }] };
        Check(AgentResume.Plan(openCode, openCodeSaved, true) is { Arguments: "--standalone --session ses_a18bE" } &&
            AgentResume.IsExplicitOpenCodeStandalone(openCode, "--session ses_a18bE --standalone") &&
            !AgentResume.IsExplicitOpenCodeStandalone(openCode, "--session ses_a18bE") &&
            !AgentResume.IsExplicitOpenCodeStandalone(command, "--standalone"),
            "OpenCode standalone session ownership was not distinguished from shared-daemon events.");

        var now = DateTime.UtcNow;
        AgentSignal Signal(string actualId, string status = "waiting") => new()
        {
            Provider = "codex", Directory = directory, ConversationId = actualId,
            SessionKey = HookPayload.SessionKey("codex", actualId), Status = status, EventUtcTicks = now.Ticks,
            Message = "private transcript fixture", ProcessChain = [new() { Id = candidate.ProcessId, StartTicks = candidate.ProcessStartTicks }]
        };
        var otherId = Guid.NewGuid().ToString("D");
        var stale = Signal(id);
        stale.EventUtcTicks = now.AddMinutes(-1).Ticks;
        var window = new WindowRecord { Handle = candidate.Handle, ProcessId = candidate.ProcessId, ProcessStartTicks = candidate.ProcessStartTicks };
        var verification = new AgentResumeVerification(savedSession, now.Ticks, "launch-fixture", 0);
        stale.AgentId = "launch-fixture";
        Check(verification.Check(stale, window) is null && verification.Check(Signal(id), window) is null,
            "A stale hook or an event without a launch token verified a new conversation.");
        Check((verification with { LaunchToken = null }).Check(Signal(id), window, processIsUnique: false) is null,
            "A shared terminal host process was treated as proof of the specific window.");
        var openCodeSession = openCodeSaved.AgentSessions.Single();
        var openCodeCheck = new AgentResumeVerification(openCodeSession, now.Ticks, "launch-fixture", 0, IsResumeLaunch: true);
        AgentSignal ObserveOpenCode(long createdTicks) => HookPayload.Parse(HookProvider.Find("opencode"), "session.viewed",
            System.Text.Json.JsonSerializer.Serialize(new
            {
                session_id = openCodeSession.Id, cwd = directory,
                session_created_ticks = createdTicks.ToString(System.Globalization.CultureInfo.InvariantCulture)
            }), "launch-fixture", [], 0, now.AddSeconds(1).Ticks);
        Check(openCodeCheck.Check(ObserveOpenCode(now.AddDays(-1).Ticks), window) == RecoveryState.ResumeConfirmed &&
            openCodeCheck.Check(ObserveOpenCode(now.AddMilliseconds(10).Ticks), window) == RecoveryState.ResumeMismatch &&
            openCodeCheck.Check(ObserveOpenCode(0), window) is null &&
            (openCodeCheck with { IsResumeLaunch = false }).Check(ObserveOpenCode(0), window) == RecoveryState.ResumeConfirmed,
            "An OpenCode launch must verify the conversation existed before launch even if the ID was reused.");
        openCodeSession.CreatedUtcTicks = now.AddDays(-2).Ticks;
        Check(openCodeCheck.Check(ObserveOpenCode(now.AddDays(-1).Ticks), window) == RecoveryState.ResumeMismatch &&
            openCodeCheck.Check(ObserveOpenCode(openCodeSession.CreatedUtcTicks), window) == RecoveryState.ResumeConfirmed,
            "Retrying a replaced OpenCode session verified the reused ID rather than its original creation time.");

        Store.DirectoryPath = profile;
        try
        {
            using (var session = new WorkspaceSession(AppConfig.Default(), backend))
            {
                session.Config.RememberAgentSessions = true;
                saved.Id = Guid.NewGuid().ToString("N");
                saved.WorkspaceId = session.Current.Id;
                session.Pending.Add(saved);
                session.AttachSavedWindow(saved, candidate);
                var panel = session.Panels.Single();
                Check(session.RecoveryReportRows().Single().State == RecoveryState.ResumeWaiting && !session.CanOpenConversation(panel, savedSession.Key),
                    "Docking the window was treated as proof of the saved conversation.");
                var sibling = Candidate(720, "Undocked sibling from same process");
                sibling.ProcessId = candidate.ProcessId;
                sibling.ProcessStartTicks = candidate.ProcessStartTicks;
                backend.Candidates.Add(sibling);
                Check(!session.ReceiveAgentSignal(Signal(Guid.NewGuid().ToString("D"), "working")),
                    "Process ancestry guessed the docked half of a shared host with another live window.");
                backend.Candidates.Remove(sibling);
                Check(session.ReceiveAgentSignal(Signal(otherId)) && session.RecoveryReportRows().Single().State == RecoveryState.ResumeMismatch &&
                    panel.AgentSessions.Single().Id == id, "A mismatched hook silently replaced the saved conversation.");
                Check(session.ReceiveAgentSignal(Signal(id, "working")) && session.RecoveryReportRows().Single().State == RecoveryState.ResumeConfirmed &&
                    session.CanOpenConversation(panel, savedSession.Key), "An exact real hook did not confirm the reopened conversation.");

                var openCodeWaiting = HookPayload.Parse(HookProvider.Find("opencode"), "permission.asked",
                    """{"session_id":"ses_a18bE"}""", null, [], candidate.Handle.ToInt64(), now.AddMilliseconds(10).Ticks);
                var openCodeViewed = ObserveOpenCode(openCodeSession.CreatedUtcTicks);
                openCodeViewed.Handle = candidate.Handle.ToInt64();
                Check(session.ReceiveAgentSignal(openCodeWaiting) && session.ReceiveAgentSignal(openCodeViewed) &&
                    session.AgentActivities().Any(item => item.Key == openCodeSession.Key && item.NeedsAttention) && panel.AgentStatus == "waiting",
                    "Viewing an OpenCode conversation cleared an outstanding permission request.");

                var queued = Signal(Guid.NewGuid().ToString("D"), "done");
                var probe = Signal(Guid.NewGuid().ToString("D"));
                probe.TestId = Guid.NewGuid().ToString("N");
                Check(!AgentOutbox.TryEnqueue(profile, probe, now) && await AgentBridge.DeliverHookAsync(queued) == 0,
                    "An offline event was not queued or a test event entered the live outbox.");
                Check(AgentOutbox.TryEnqueue(profile, queued, now) && AgentOutbox.Read(profile, now).Length == 1,
                    "Repeating the same source event consumed another outbox slot.");
                var item = AgentOutbox.Read(profile, now).Single();
                var persisted = File.ReadAllText(item.Path);
                Check(!persisted.Contains(queued.ConversationId) && !persisted.Contains(queued.Message) &&
                    !persisted.Contains("resume-outbox-profile") && !persisted.Contains("modern-core-tests-") && item.Signal.ProcessChain is null &&
                    item.Signal.Directory is null && item.Directory?.Key == AgentDirectoryHint.FromPath(directory)?.Key &&
                    AgentOutbox.Read(oldProfile, now).Length == 0, "Outbox storage leaked transcript, raw ID, process information, or crossed profiles.");
                var notifications = 0;
                session.AgentStatusTransition += _ => notifications++;
                Check(await session.ReplayAgentOutboxAsync([item]) && await session.ReplayAgentOutboxAsync([item]) && notifications == 0 &&
                    session.InboxEntries(now).Count(entry => entry.Key == queued.SessionKey && !entry.Read) == 1,
                    "Replaying persisted events sent a duplicate notification or failed to keep the event unread.");
                AgentOutbox.Acknowledge(profile, [item]);
                Check(AgentOutbox.Read(profile, now).Length == 0 && AgentOutbox.TryEnqueue(profile, queued, now),
                    "Committed outbox entries were not acknowledged.");
            }
            ProfileResetStore.Queue(ProfileResetOptions.AgentData, new HashSet<string>());
            Check(ProfileResetStore.ApplyPending() == ProfileResetOptions.AgentData && AgentOutbox.Read(profile, now).Length == 0,
                "Resetting agent data retained offline events.");
        }
        finally { Store.DirectoryPath = oldProfile; }
        report.Add("PASS strict conversation proof, private resume launcher, sanitized outbox replay and agent-data reset.");
    }
}
