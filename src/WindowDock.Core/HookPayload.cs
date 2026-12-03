#nullable disable
using System;
using System.Collections.Generic;
using System.Runtime.Serialization;
using System.Text;
using System.Linq;
namespace WindowDock {
    [DataContract] public sealed class AgentSignal
    {
        [DataMember] public long Handle;
        [DataMember] public string AgentId,Status,Message;
        [DataMember] public string Provider,SessionKey,Directory;
        [DataMember(EmitDefaultValue = false)] public string ConversationId;
        [DataMember(EmitDefaultValue = false)] public long ConversationCreatedUtcTicks;
        [DataMember(EmitDefaultValue = false)] public bool SessionViewed;
        [DataMember(EmitDefaultValue = false)] public string TestId,TestStep;
        [DataMember] public long ConsoleHandle,EventUtcTicks;
        [DataMember] public System.Collections.Generic.List<HookProcess> ProcessChain;
    }
    [DataContract] public sealed class HookProcess
    {
        [DataMember] public int Id;
        [DataMember] public long StartTicks;
    }
internal static class HookPayload {
        public static string SessionKey(string provider,string session)
        { return provider+":"+HookInstaller.Hash(Encoding.UTF8.GetBytes(session)); }
        public static string Status(HookProvider provider,string ev,JsonNode payload)
        {
            if(provider.Id=="copilot") return ev switch
            {
                "sessionStart" or "sessionEnd"=>"clear",
                "userPromptSubmitted"=>"working",
                "agentStop"=>"done",
                "errorOccurred"=>"error",
                "notification" or "Notification" when payload.String("notification_type") is "permission_prompt" or "elicitation_dialog"=>"waiting",
                _=>null
            };
            if(provider.OpenCodePlugin) return ev switch
            {
                "session.created" or "session.viewed" or "session.deleted" or "session.execution.interrupted"=>"clear",
                "session.execution.started" or "permission.replied" or "form.replied"=>"working",
                "session.execution.succeeded"=>"done",
                "session.execution.failed"=>"error",
                "permission.asked" or "form.created"=>"waiting",
                _=>null
            };
            if(ev=="SessionStart"||ev=="SessionEnd"||ev=="Interrupt") return "clear";
            if(ev=="Stop"||ev=="AfterAgent") return "done";
            if(ev=="StopFailure") return "error";
            if(ev=="PermissionRequest") return "waiting";
            if(ev=="Notification")
            {
                string type=payload.String("notification_type");
                if(provider.Id=="claude") return type=="permission_prompt"||type=="elicitation_dialog"?"waiting":null;
                if(provider.Id=="gemini") return type=="ToolPermission"?"waiting":null;
                return null;
            }
            if(ev=="UserPromptSubmit"||ev=="BeforeAgent"||ev=="PreToolUse"||ev=="PostToolUse"||ev=="BeforeTool"||ev=="AfterTool") return "working";
            return null;
        }
        public static AgentSignal Parse(HookProvider provider,string fallback,string json,string agentId,List<HookProcess> parents,long console,long eventTicks)
        {
            JsonNode root=JsonSyntax.Parse(json); if(root.Kind!="object") return null;
            string ev=root.String("hook_event_name")??fallback;
            if(!String.IsNullOrEmpty(fallback)&&!String.Equals(ev,fallback,provider.FlatHooks?StringComparison.OrdinalIgnoreCase:StringComparison.Ordinal)) return null;
            if(provider.FlatHooks && ev!=null)
                ev=provider.Events.FirstOrDefault(name=>name.Equals(ev,StringComparison.OrdinalIgnoreCase))??ev;
            if(!provider.Events.Contains(ev)) return null;
            // Explicit subagent events must never mark a whole terminal as complete.
            if(root.IsTrue("is_subagent") || root.String("agent_id")!=null && provider.Id=="qwen" ||
               provider.FlatHooks && (root.IsTrue("isSubagent") || root.String("subagentId")!=null)) return null;
            string status=Status(provider,ev,root); if(status==null) return null;
            string session=root.String("session_id")??root.String("thread_id")??root.String("sessionId");
            if(String.IsNullOrWhiteSpace(session)||session.Length>512||session.Any(char.IsControl)) return null;
            string directory=root.String("cwd")??"";
            if(directory.Length>2048||directory.Any(char.IsControl)) directory="";
            string testId=root.String("windowdock_test_id");
            if(testId!=null)
            {
                if(ev!=provider.StartEvent||!Guid.TryParseExact(testId,"N",out Guid correlation)||
                    correlation==Guid.Empty||session!=HookVerification.SessionPrefix+testId) return null;
                return new AgentSignal { AgentId=agentId,Provider=provider.Id,Directory=directory,TestId=testId,TestStep="callback",
                    ConsoleHandle=console,ProcessChain=parents,EventUtcTicks=eventTicks,Status="probe" };
            }
            return new AgentSignal { AgentId=agentId,Provider=provider.Id,SessionKey=SessionKey(provider.Id,session),Directory=directory,
                ConversationId=AgentResume.ParseId(provider.Id,session),
                ConversationCreatedUtcTicks=provider.OpenCodePlugin?CreationTicks(root.String("session_created_ticks")):0,
                SessionViewed=provider.OpenCodePlugin&&ev=="session.viewed",
                ConsoleHandle=console,ProcessChain=parents,EventUtcTicks=eventTicks,Status=status,
                Message=status=="waiting"?L10n.Get("HookPayload.TheAgentIsRequestingPermission"):status=="error"?L10n.Get("HookPayload.AgentError"):"" };
        }
        private static long CreationTicks(string value) => long.TryParse(value, System.Globalization.NumberStyles.None,
            System.Globalization.CultureInfo.InvariantCulture, out var ticks) && ticks >= DateTime.UnixEpoch.Ticks &&
            ticks <= DateTime.MaxValue.Ticks ? ticks : 0;
}
}
