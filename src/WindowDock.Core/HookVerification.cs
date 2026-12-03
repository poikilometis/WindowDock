namespace WindowDock;

internal static class HookVerification
{
    internal const string EventName = "SessionStart";
    internal const string SessionPrefix = "windowdock-test-";

    internal static string ConfiguredCommand(HookProvider provider, string project, string executable)
    {
        var path = HookInstaller.ManagedPath(project, provider.RelativePath);
        var file = HookFile.Read(path);
        var root = JsonSyntax.Parse(file.Text);
        var groups = root.Get("hooks")?.Get(EventName);
        var expected = HookCommands.Create(provider, EventName, executable);
        if (groups?.Kind == "array")
        {
            foreach (var group in groups.Items)
            {
                var handlers = group.Get("hooks");
                if (handlers?.Kind != "array") continue;
                foreach (var handler in handlers.Items)
                {
                    if (handler.String("type") != "command") continue;
                    var command = handler.String("command");
                    if (provider.Id == "codex")
                        command = handler.String("commandWindows") ?? handler.String("command_windows") ?? command;
                    // A marker alone can be copied into an arbitrary script. Run only the command generated for this executable.
                    if (command == expected) return command;
                }
            }
        }
        throw new InvalidOperationException(L10n.Format("HookTest.NoConfiguredHook", provider.Name));
    }

    internal static string TerminalCommand(HookProvider provider, string project, Guid id, string executable)
    {
        static string Literal(string value) => "'" + value.Replace("'", "''", StringComparison.Ordinal) + "'";
        return $"& {Literal(executable)} --test-agent-hook {provider.Id} {Literal(project)} {id:N} | Out-Host";
    }
}

internal sealed partial class WorkspaceSession
{
    internal RuntimePanel? ResolveHookTestPanel(AgentSignal signal) =>
        Resolve(signal) is { } panel && Backend.IsAlive(panel.Record) ? panel : null;
}
