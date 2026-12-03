using System.Runtime.Serialization;

namespace WindowDock;

[DataContract]
public sealed class SavedAgentSession
{
    [DataMember] public string Provider = "", Id = "", Key = "", Directory = "";
    [DataMember(EmitDefaultValue = false)] public long CreatedUtcTicks;
}

internal static class AgentResume
{
    internal static string? ParseId(string? value) => Guid.TryParseExact(value, "D", out var id) && id != Guid.Empty
        ? id.ToString("D") : null;

    internal static string? ParseId(string? provider, string? value)
    {
        if (provider != "opencode") return ParseId(value);
        return value is { Length: > 3 and <= 128 } && value.StartsWith("ses", StringComparison.Ordinal) &&
            !value.Contains("..", StringComparison.Ordinal) &&
            value.AsSpan(3).IndexOfAnyExcept("0123456789abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ._-") < 0 ? value : null;
    }

    internal static string? ProviderFor(ProjectCommand command)
    {
        var program = Path.GetFileNameWithoutExtension(command.Executable);
        return HookProvider.All.FirstOrDefault(provider => provider.CommandName.Equals(program, StringComparison.OrdinalIgnoreCase))?.Id;
    }

    internal static string Arguments(ProjectCommand command, SavedPanel? saved, bool resume)
    {
        var ordinary = command.Arguments ?? "";
        if (!resume) return ordinary;
        var direct = ProviderFor(command);
        var sessions = Sessions(command, saved, command.ResumeSessionKey).Take(2).ToArray();
        var id = sessions.Length == 1 ? sessions[0].Id : null;
        if (!string.IsNullOrWhiteSpace(command.ResumeArguments))
        {
            if (!command.ResumeArguments.Contains("{sessionId}", StringComparison.Ordinal)) return command.ResumeArguments;
            if (id is null) throw new InvalidOperationException(L10n.Get("Recovery.NoUniqueAgentSession"));
            return command.ResumeArguments.Replace("{sessionId}", id, StringComparison.Ordinal);
        }
        var standalone = direct == "opencode" && ordinary.Trim() == "--standalone";
        if (direct is null || !string.IsNullOrWhiteSpace(ordinary) && !standalone) return ordinary;
        if (sessions.Length > 1 || id is null && !string.IsNullOrWhiteSpace(command.ResumeSessionKey))
            throw new InvalidOperationException(L10n.Get("Recovery.NoUniqueAgentSession"));
        if (id is null) return ordinary;
        return (standalone ? "--standalone " : "") + ProviderArguments(direct, id);
    }

    internal static bool HasSavedConversation(ProjectCommand? command, SavedPanel? saved) => saved is not null &&
        (saved.AgentSessions?.Count > 0 || !string.IsNullOrWhiteSpace(command?.ResumeSessionKey) ||
         command?.ResumeArguments?.Contains("{sessionId}", StringComparison.Ordinal) == true);

    internal static SavedAgentSession[] Sessions(ProjectCommand? command, SavedPanel? saved, string? key = null)
    {
        var provider = command is null ? null : ProviderFor(command) ??
            (command.IntegrationId == "auto" ? HookProvider.Detect(command)?.Id : command.IntegrationId);
        return (saved?.AgentSessions ?? []).Where(item => item is not null && HookProvider.Find(item.Provider) is not null &&
            ParseId(item.Provider, item.Id) is not null && !string.IsNullOrWhiteSpace(item.Key) &&
            (string.IsNullOrWhiteSpace(key) || item.Key == key) && (string.IsNullOrEmpty(provider) || item.Provider == provider) &&
            (command is null || SameDirectory(item.Directory, command.Directory)))
            .DistinctBy(item => (item.Provider, ParseId(item.Provider, item.Id))).ToArray();
    }

    internal static AgentResumePlan? Plan(ProjectCommand command, SavedPanel? saved, bool resume, string? key = null)
    {
        if (!resume || !HasSavedConversation(command, saved)) return null;
        var sessions = Sessions(command, saved, key ?? command.ResumeSessionKey);
        if (sessions.Length != 1) throw new InvalidOperationException(L10n.Get("Recovery.NoUniqueAgentSession"));
        var session = sessions[0];
        var id = ParseId(session.Provider, session.Id)!;
        var template = command.ResumeArguments ?? "";
        var direct = ProviderFor(command);
        var standalone = direct == "opencode" && command.Arguments?.Trim() == "--standalone";
        if (command.UsesShortcut(command.Executable) || !template.Contains("{sessionId}", StringComparison.Ordinal) &&
            (!string.IsNullOrWhiteSpace(template) || direct is null || !string.IsNullOrWhiteSpace(command.Arguments) && !standalone))
            throw new InvalidOperationException(L10n.Format("Recovery.ResumeLauncherRequired", "{sessionId}"));
        return string.IsNullOrWhiteSpace(template) ? new(session, (standalone ? "--standalone " : "") + ProviderArguments(session.Provider, id), true) :
            new(session, template.Replace("{sessionId}", id, StringComparison.Ordinal), false);
    }

    internal static bool IsExplicitOpenCodeStandalone(ProjectCommand command, string arguments)
    {
        if (ProviderFor(command) != "opencode") return false;
        return arguments.Split((char[]?)null, StringSplitOptions.RemoveEmptyEntries) switch
        {
            ["--standalone"] => true,
            ["--standalone", "--session" or "-s", var id] => ParseId("opencode", id) is not null,
            ["--session" or "-s", var id, "--standalone"] => ParseId("opencode", id) is not null,
            _ => false
        };
    }

    private static string ProviderArguments(string provider, string id) => provider switch
    {
        "codex" => "resume " + id,
        "copilot" => "--resume=" + id,
        "opencode" => "--session " + id,
        _ => "--resume " + id
    };

    internal static bool SameDirectory(string? first, string? second)
    {
        if (string.IsNullOrWhiteSpace(first) || string.IsNullOrWhiteSpace(second)) return false;
        try
        {
            var comparison = OperatingSystem.IsWindows() ? StringComparison.OrdinalIgnoreCase : StringComparison.Ordinal;
            return string.Equals(Normalize(first), Normalize(second), comparison);
        }
        catch (ArgumentException) { return false; }
        catch (NotSupportedException) { return false; }
        static string Normalize(string directory) => Path.TrimEndingDirectorySeparator(Path.GetFullPath(Environment.ExpandEnvironmentVariables(directory)));
    }
}

internal sealed record AgentResumePlan(SavedAgentSession Session, string Arguments, bool Generated);

internal sealed partial class WorkspaceSession
{
    internal IReadOnlyList<SavedAgentSession> ProjectSessions(ProjectProfile project, ProjectCommand command) =>
        Panels.Where(panel => panel.ProjectId == project.Id && panel.CommandId == command.Id).SelectMany(panel => panel.AgentSessions)
            .Concat(Pending.Where(panel => panel.ProjectId == project.Id && panel.CommandId == command.Id)
                .SelectMany(panel => panel.AgentSessions ?? []))
            .Where(item => item is not null && AgentResume.ParseId(item.Provider, item.Id) is not null)
            .DistinctBy(item => item.Key).ToArray();

    internal void RememberAgentSessions(bool enabled)
    {
        if (Config.RememberAgentSessions == enabled) return;
        Config.RememberAgentSessions = enabled;
        if (enabled)
        {
            foreach (var entry in HookSessions.Values)
                if (Panels.FirstOrDefault(panel => panel.Id == entry.PanelId) is { } panel)
                    StoreAgentSession(panel, entry.Signal);
        }
        else
        {
            foreach (var panel in Panels) panel.AgentSessions.Clear();
            foreach (var panel in Pending) panel.AgentSessions = null;
        }
        Save();
    }

    private void StoreAgentSession(RuntimePanel panel, AgentSignal signal)
    {
        if (!VerifyAgentResume(panel, signal)) return;
        if (!Config.RememberAgentSessions || HookProvider.Find(signal.Provider) is null ||
            AgentResume.ParseId(signal.Provider, signal.ConversationId) is not { } id || string.IsNullOrWhiteSpace(signal.SessionKey) ||
            string.IsNullOrWhiteSpace(signal.Directory) || signal.Directory.Length > 2048) return;
        var previous = panel.AgentSessions.FindIndex(item => item.Key == signal.SessionKey);
        var known = previous >= 0 ? panel.AgentSessions[previous] : null;
        var created = known?.CreatedUtcTicks is > 0 ? known.CreatedUtcTicks : signal.ConversationCreatedUtcTicks;
        if (known is not null && known.Directory == signal.Directory && known.CreatedUtcTicks == created) return;
        if (previous >= 0) panel.AgentSessions.RemoveAt(previous);
        if (panel.AgentSessions.Count == 25) panel.AgentSessions.RemoveAt(0);
        panel.AgentSessions.Add(new()
        {
            Provider = signal.Provider, Id = id, Key = signal.SessionKey, Directory = signal.Directory, CreatedUtcTicks = created
        });
        RequestSave();
    }
}
