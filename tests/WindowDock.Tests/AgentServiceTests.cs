using System.Text.Json;
using WindowDock;

namespace WindowDock.Tests;

internal static partial class Program
{
    private static void AgentServiceAdapters()
    {
        var id = Guid.NewGuid().ToString("D");
        var copilot = HookProvider.Find("copilot")!;
        var waiting = HookPayload.Parse(copilot, "notification",
            JsonSerializer.Serialize(new { sessionId = id, notification_type = "elicitation_dialog", hook_event_name = "Notification", cwd = root }),
            "token", [], 0, 0);
        Check(waiting?.Status == "waiting" && waiting.ConversationId == id &&
            waiting.SessionKey == HookPayload.SessionKey(copilot.Id, id), "Copilot CLI notification or session identity was lost.");
        Check(HookPayload.Parse(copilot, "notification",
            JsonSerializer.Serialize(new { sessionId = id, notification_type = "completion_sound" }), "", [], 0, 0) is null,
            "A non-actionable Copilot notification became an approval prompt.");
        var existing = "{\"version\":1,\"hooks\":{\"sessionStart\":[{\"type\":\"command\",\"bash\":\"echo keep\"}]}}";
        var written = HookConfigEditor.Edit(existing, copilot, RuntimePaths.Executable, true);
        Check(HookConfigEditor.OwnedCount(written, copilot) == copilot.Events.Length &&
            JsonSyntax.Parse(written).Get("hooks").Get("sessionStart").Items.Count == 2,
            "Copilot hooks used the wrong shape or overwrote an unrelated hook.");

        var qwen = HookProvider.Find("qwen")!;
        Check(HookPayload.Parse(qwen, "StopFailure", JsonSerializer.Serialize(new { session_id = id }),
            "", [], 0, 0)?.Status == "error", "Qwen stop failure was treated as successful completion.");
        Check(HookPayload.Parse(qwen, "Stop", JsonSerializer.Serialize(new { session_id = id, agent_id = "child" }),
            "", [], 0, 0) is null, "A Qwen subagent marked the main task finished.");

        var provider = HookProvider.Find("opencode")!;
        var plugin = OpenCodeHook.Render(RuntimePaths.Executable);
        Check(OpenCodeHook.Owned(plugin) && plugin.Contains("ctx.event.subscribe") && plugin.Contains(HookCommands.ManifestName),
            "OpenCode v2 did not get a managed event observer.");
        Check(HookPayload.Parse(provider, "session.execution.succeeded", """{"session_id":"ses_123abcdef","cwd":"C:/work"}""",
            "", [], 0, 0) is { Status: "done", ConversationId: "ses_123abcdef" }, "OpenCode v2 lost its non-GUID session identity.");
        Check(OpenCodeHook.SessionLink("ses_research-v2.1")?.AbsoluteUri == "opencode://session/ses_research-v2.1" &&
            OpenCodeHook.SessionLink("ses_a..v2") is null && OpenCodeHook.SessionLink("ses_a/../b") is null,
            "OpenCode session links rejected a valid custom ID or accepted an unsafe ID.");

        using var github = JsonDocument.Parse("""
            { "tasks": [
              { "id": "a", "name": "Review", "state": "waiting_for_user", "html_url": "https://github.com/o/r/copilot/tasks/a",
                "artifacts": [{"type":"pull","data":{"id":42}}] },
              { "id": "b", "name": "Failure", "state": "failed", "html_url": "https://not-github.example/copilot" }
            ] }
            """);
        var items = AgentServices.ParseGithub(github.RootElement, "o/r");
        Check(items[0] is { NeedsAttention: true, State: "waiting" } && items[0].ResultUrl?.AbsoluteUri == "https://github.com/o/r/pull/42" &&
            items[1] is { NeedsAttention: true, State: "error", SessionUrl: null }, "Cloud Copilot status or validated destination was incorrect.");
        using var claude = JsonDocument.Parse("""{ "data": [{"id":"sess_a","title":"Research","status":"running"}] }""");
        Check(AgentServices.ParseClaude(claude.RootElement).Single() is { Id: "sess_a", Title: "Research", State: "working" },
            "Claude Managed Agents did not return a readable session.");
        var idle = AgentServices.ParseClaude(claude.RootElement).Single() with { State = "idle" };
        using var waitingEvents = JsonDocument.Parse("""
            { "data": [{"type":"session.status_idle", "stop_reason":{"type":"requires_action"}}] }
            """);
        using var completedEvents = JsonDocument.Parse("""
            { "data": [{"type":"session.status_idle", "stop_reason":{"type":"end_turn"}}, {"type":"session.status_running"}] }
            """);
        using var interruptedEvents = JsonDocument.Parse("""
            { "data": [{"type":"session.status_idle", "stop_reason":{"type":"end_turn"}}, {"type":"user.interrupt"}] }
            """);
        Check(AgentServices.ParseClaudeEvents(idle, waitingEvents.RootElement).NeedsAttention &&
            AgentServices.ParseClaudeEvents(idle, completedEvents.RootElement).State == "done" &&
            AgentServices.ParseClaudeEvents(idle, interruptedEvents.RootElement).State == "idle",
            "Claude Managed Agents confused a blocked or interrupted turn with completion.");
        Check(AgentServices.Repositories("o/r, o/r\n../bad \n test/..\n demo/right").SequenceEqual(["o/r", "demo/right"]),
            "Cloud sources failed to validate repository names.");
        report.Add("PASS Copilot CLI, Qwen Code, OpenCode v2, and cloud agent payloads, with safe session and PR links.");
    }
}
