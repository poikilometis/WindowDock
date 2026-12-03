using System.ComponentModel;
using System.Runtime.CompilerServices;

namespace WindowDock;

internal abstract class ObservableObject : INotifyPropertyChanged
{
    public event PropertyChangedEventHandler? PropertyChanged;
    protected void Notify([CallerMemberName] string? name = null) => PropertyChanged?.Invoke(this, new(name));
    protected bool Set<T>(ref T field, T value, [CallerMemberName] string? name = null)
    {
        if (EqualityComparer<T>.Default.Equals(field, value)) return false;
        field = value; Notify(name); return true;
    }
}

internal sealed class RuntimePanel(WindowRecord record, string? savedId = null) : ObservableObject
{
    private const int MaximumHookKeys = 256;
    public WindowRecord Record { get; } = record;
    private string id = savedId ?? Guid.NewGuid().ToString("N");
    public string Id { get => id; private set => Set(ref id, value); }
    public void AssignRoleId(string value) => Id = value;
    public string WorkspaceId { get => Record.WorkspaceId; set { Record.WorkspaceId = value; Notify(); } }
    internal int LayoutSlot { get; set; } = -1;
    private string alias = "", title = record.Title ?? "", status = "", message = "";
    private bool selected, attention;
    public string Alias { get => alias; set { if (Set(ref alias, value)) Notify(nameof(Caption)); } }
    public string Title { get => title; set { if (Set(ref title, value)) Notify(nameof(Caption)); } }
    public string Caption => string.IsNullOrWhiteSpace(Alias) ? Title : Alias;
    public string AgentStatus { get => status; set { if (Set(ref status, value)) Notify(nameof(StatusText)); } }
    public string AgentMessage { get => message; set => Set(ref message, value); }
    public bool Selected { get => selected; set => Set(ref selected, value); }
    public bool Attention { get => attention; set { if (Set(ref attention, value)) Notify(nameof(StatusText)); } }
    public string StatusText => AgentStatus switch { "working" => L10n.Get("RuntimePanel.Working"), "waiting" => L10n.Get("RuntimePanel.NeedsInput"), "done" => L10n.Get("RuntimePanel.Done"), "error" => L10n.Get("RuntimePanel.Error"), _ => Attention ? L10n.Get("RuntimePanel.Attention") : "" };
    public string AgentId { get; set; } = "";
    public string ProjectId { get; set; } = "";
    public string CommandId { get; set; } = "";
    internal string? RecoveryShortcutId { get; set; }
    public long ActivatedUtc { get; set; }
    public List<string> HookSessions { get; set; } = [];
    public List<SavedAgentSession> AgentSessions { get; set; } = [];
    public List<TerminalTarget> TerminalTargets { get; set; } = [];
    public bool KeepTerminalHistory { get; set; }
    internal SurfaceStyle? Style { get; set; }
    public long AgentSignalUtcTicks { get; set; }

    internal static List<string> NormalizeHookKeys(IEnumerable<string>? keys) =>
        (keys ?? []).Where(ValidHookKey).TakeLast(MaximumHookKeys).Distinct(StringComparer.Ordinal).ToList();

    private static bool ValidHookKey(string? key) => key is { Length: > 0 and <= 256 } && !key.Any(char.IsControl);

    internal bool RememberHookKey(string key)
    {
        if (!ValidHookKey(key) || HookSessions.Contains(key)) return false;
        if (HookSessions.Count >= MaximumHookKeys)
        {
            var removable = HookSessions.FindIndex(old => !TerminalTargets.Any(target => target.Key == old) &&
                !AgentSessions.Any(session => session.Key == old));
            if (removable < 0) return false;
            HookSessions.RemoveAt(removable);
        }
        HookSessions.Add(key);
        return true;
    }
    public SavedPanel Capture() => new()
    {
        Id = Id, WorkspaceId = WorkspaceId, Alias = Alias, Title = Title, ProcessName = Record.ProcessName,
        ClassName = Record.ClassName, Handle = Record.Handle, ProcessId = Record.ProcessId, ProcessStartTicks = Record.ProcessStartTicks,
        AgentId = AgentId, HookSessions = [..HookSessions], Order = LayoutSlot, LastSeenUtc = DateTime.UtcNow.Ticks,
        ProjectId = ProjectId, CommandId = CommandId, RecoveryShortcutId = RecoveryShortcutId, ActivatedUtc = ActivatedUtc, Linked = Record.Linked,
        ExecutablePath = Record.ExecutablePath, ProjectDirectory = Record.ProjectDirectory,
        AgentSessions = AgentSessions.Count == 0 ? null : [..AgentSessions],
        TerminalTargets = TerminalTargets.Count == 0 ? null : [..TerminalTargets],
        KeepTerminalHistory = KeepTerminalHistory, Style = Style
    };
    public void Restore(SavedPanel saved)
    {
        Alias = saved.Alias ?? ""; AgentId = saved.AgentId ?? ""; HookSessions = NormalizeHookKeys(saved.HookSessions);
        ProjectId = saved.ProjectId ?? ""; CommandId = saved.CommandId ?? ""; ActivatedUtc = saved.ActivatedUtc;
        RecoveryShortcutId = saved.RecoveryShortcutId;
        Record.ProjectDirectory ??= saved.ProjectDirectory;
        AgentSessions = (saved.AgentSessions ?? []).Where(item => item is not null && AgentResume.ParseId(item.Provider, item.Id) is not null &&
            HookProvider.Find(item.Provider) is not null && !string.IsNullOrWhiteSpace(item.Directory))
            .DistinctBy(item => item.Key).Take(25).ToList();
        TerminalTargets = (saved.TerminalTargets ?? []).Where(item => item is not null && item.Valid && HookSessions.Contains(item.Key))
            .DistinctBy(item => item.Key).Take(25).ToList();
        KeepTerminalHistory = saved.KeepTerminalHistory;
        Style = saved.Style;
    }
}

internal sealed record PendingHookSession(AgentSignal Signal, DateTime LastSeen, string? PanelId = null, DateTime? StateSince = null);
internal sealed record PanelHistory(SavedPanel Saved, WindowRecord Record, string Status, string Message, bool Attention);
internal sealed record WorkspaceHistory(string Name, List<WorkspaceConfig> Workspaces, string Selected, List<PanelHistory> Panels,
    List<SavedPanel> Pending, List<WindowRule>? Rules);
