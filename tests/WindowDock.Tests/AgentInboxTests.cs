using WindowDock;

namespace WindowDock.Tests;

internal static partial class Program
{
    private static void AgentInboxPersistence()
    {
        var backend = new FakeBackend();
        var key = "codex:inbox-fixture";
        var firstSignal = new AgentSignal { Handle = 671, Status = "waiting", SessionKey = key, Provider = "codex", EventUtcTicks = 1,
            Message = "private test transcript", ConversationId = "private test session", Directory = Path.Combine(root, "private-parent", "Project") };
        string id;
        using (var session = Session(backend))
        {
            var candidate = Candidate(671);
            backend.Candidates.Add(candidate);
            var panel = session.Attach(candidate);
            AgentActivity? transition = null;
            session.AgentStatusTransition += activity => transition = activity;
            Check(session.ReceiveAgentSignal(firstSignal), "Inbox fixture did not bind to its window.");
            var requested = session.InboxEntries(DateTime.UtcNow).Single();
            id = requested.Id;
            Check(transition?.InboxId == id && requested.Key == key && requested.ProjectLabel == "Project" && session.InboxPanel(requested) == panel,
                "Inbox lost the exact source panel or project grouping.");
            session.ReceiveAgentSignal(firstSignal);
            Check(session.InboxEntries(DateTime.UtcNow).Count() == 1, "A duplicate waiting status created a second inbox entry.");
            session.ToggleInboxSnooze(id);
            var now = DateTime.UtcNow;
            var snoozed = session.InboxEntries(now).Single();
            Check(snoozed.IsSnoozed(now) && !snoozed.IsUnread(now) && snoozed.IsUnread(now.AddMinutes(16)) &&
                session.NextInboxRefresh(now) == snoozed.SnoozedUntilUtc, "Snoozing did not remove the entry from unread until the deadline.");
        }

        var persisted = File.ReadAllText(Path.Combine(Store.DirectoryPath, "agent-inbox.json"));
        Check(!persisted.Contains("private test") && !persisted.Contains("private-parent"), "Inbox contains raw hook payload or project path.");
        using (var restarted = new WorkspaceSession(AppConfig.Default(), backend))
        {
            var now = DateTime.UtcNow;
            var entry = restarted.InboxEntries(now).Single();
            Check(entry.Id == id && entry.IsSnoozed(now), "Inbox snooze was lost on restart.");
            var repeatedNotifications = 0;
            restarted.AgentStatusTransition += _ => repeatedNotifications++;
            restarted.ReceiveAgentSignal(firstSignal);
            Check(restarted.InboxEntries(now).Count() == 1 && repeatedNotifications == 0,
                "An old source event was added or notified twice after restart.");
            restarted.ToggleInboxSnooze(id);
            Check(restarted.InboxEntries(now).Single().IsUnread(now), "Ending snooze did not return the entry to unread.");
            restarted.MarkInboxRead(id);
        }

        using var inbox = new AgentInbox(Store.DirectoryPath);
        var moment = DateTime.UtcNow;
        Check(inbox.Recent(moment).Single() is { Read: true } loaded && loaded.Id == id, "The read state was lost on restart.");
        for (var index = 0; index < AgentInbox.MaximumEntries + 1; index++)
            inbox.Record("codex:fixture-" + index, new() { Status = "done" }, null, null, moment);
        Check(inbox.Recent(moment).Count() == AgentInbox.MaximumEntries && inbox.Recent(moment).All(entry => entry.Id != id),
            "The inbox history did not enforce its entry limit.");
        Check(!inbox.Recent(moment.AddDays(31)).Any(), "Inbox events are shown after their retention period.");
        report.Add("PASS persisted agent inbox, source routing, metadata-only history, duplicate protection, snooze, read state and bounded retention.");
    }
}
