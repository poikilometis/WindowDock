using System.Runtime.Serialization;
using System.Security.Cryptography;

namespace WindowDock;

[DataContract]
public sealed class DisplayLayoutProfile
{
    [DataMember] public string Topology { get; set; } = "";
    [DataMember] public string Name { get; set; } = "";
    [DataMember] public int MonitorCount { get; set; }
    [DataMember] public List<DisplayTabLayout> Tabs { get; set; } = [];

    internal bool IsValid => Topology is { Length: 64 } && Topology.All(Uri.IsHexDigit) &&
        Name is { Length: > 0 and <= 48 } && !string.IsNullOrWhiteSpace(Name) && MonitorCount > 0;
}

[DataContract]
public sealed class DisplayTabLayout
{
    [DataMember] public string TabId { get; set; } = "";
    [DataMember(EmitDefaultValue = false)] public string? Display { get; set; }
    [DataMember(EmitDefaultValue = false)] public string? PinnedPanelId { get; set; }
    [DataMember(EmitDefaultValue = false)] public string? StackPanelId { get; set; }
    [DataMember] public string Layout { get; set; } = "grid";
    [DataMember] public int Columns { get; set; }
    [DataMember] public double MasterRatio { get; set; }
    [DataMember] public double PrimaryRatio { get; set; }
    [DataMember] public double DualRatio { get; set; }
    [DataMember] public List<double> ColumnWeights { get; set; } = [];
    [DataMember] public List<double> RowWeights { get; set; } = [];
    [DataMember(EmitDefaultValue = false)] public SplitArea? CustomLayout { get; set; }
    [DataMember(EmitDefaultValue = false)] public Dictionary<string, int>? PanelSlots { get; set; }
    [DataMember(EmitDefaultValue = false)] public int SlotCount { get; set; }

    internal static DisplayTabLayout Capture(WorkspaceConfig tab) => new()
    {
        TabId = tab.Id, Display = tab.PresentationDisplay, Layout = tab.Layout, Columns = tab.Columns,
        MasterRatio = tab.MasterRatio, PrimaryRatio = tab.PrimaryRatio, DualRatio = tab.DualRatio,
        ColumnWeights = [.. tab.ColumnWeights], RowWeights = [.. tab.RowWeights],
        PinnedPanelId = tab.PinnedPanelId, StackPanelId = tab.StackPanelId,
        CustomLayout = tab.CustomLayout is null ? null : GroupPersistence.Clone(tab.CustomLayout),
        SlotCount = tab.LayoutSlotCount
    };

    internal void Apply(WorkspaceConfig tab)
    {
        tab.PresentationDisplay = Display is { Length: <= 512 } ? Display : null;
        tab.Layout = Layout is "grid" or "master" or "dual" or "stack" or "adaptive" or "custom" ? Layout : "grid";
        tab.Columns = Math.Clamp(Columns, 0, 6);
        tab.MasterRatio = ConfigValues.Ratio(MasterRatio, .60);
        tab.PrimaryRatio = ConfigValues.Ratio(PrimaryRatio, .58);
        tab.DualRatio = ConfigValues.Ratio(DualRatio, .5);
        tab.ColumnWeights = [.. ConfigValues.Weights(ColumnWeights)];
        tab.RowWeights = [.. ConfigValues.Weights(RowWeights)];
        tab.CustomLayout = CustomLayout?.Validate() == true ? GroupPersistence.Clone(CustomLayout) : null;
        tab.PinnedPanelId = PinnedPanelId;
        tab.StackPanelId = StackPanelId;
    }

    internal void ForgetPanels(IReadOnlySet<string> ids, bool all)
    {
        if (all || PinnedPanelId is { } pinned && ids.Contains(pinned)) PinnedPanelId = null;
        if (all || StackPanelId is { } stack && ids.Contains(stack)) StackPanelId = null;
        if (all)
        {
            PanelSlots?.Clear();
            SlotCount = 0;
        }
        else if (PanelSlots is not null)
            foreach (var id in ids) PanelSlots.Remove(id);
        if (CustomLayout?.Validate() != true) return;
        foreach (var leaf in CustomLayout.Leaves())
            if (all || leaf.PanelId is { } id && ids.Contains(id)) leaf.PanelId = null;
    }
}

internal sealed partial class WorkspaceSession
{
    internal static string DisplayProfileKey(IEnumerable<string> displays) => Convert.ToHexString(
        SHA256.HashData(Store.Serialize(displays.Order(StringComparer.Ordinal).ToArray())));

    internal DisplayLayoutProfile? ActiveDisplayLayoutProfile =>
        Config.DisplayLayoutProfiles.Find(profile => profile.Topology == Config.ActiveDisplayLayout);

    internal void CaptureActiveDisplayLayout()
    {
        if (ActiveDisplayLayoutProfile is { } active)
            active.Tabs = CaptureDisplayTabs();
    }

    internal void SwitchDisplayLayout(string topology, IReadOnlySet<string> displays)
    {
        if (topology == Config.ActiveDisplayLayout || displays.Count == 0) return;
        var old = ActiveDisplayLayoutProfile;
        CaptureActiveDisplayLayout();
        var profile = Config.DisplayLayoutProfiles.Find(item => item.Topology == topology);
        if (profile is null)
        {
            var name = L10n.Get(displays.Count == 1 ? "DisplayProfiles.Laptop" : "DisplayProfiles.Dock");
            var uniqueName = name;
            for (var suffix = 2; Config.DisplayLayoutProfiles.Any(item => item.Name == uniqueName); suffix++)
                uniqueName = $"{name} ({suffix})";
            profile = new() { Topology = topology, Name = uniqueName, MonitorCount = displays.Count,
                Tabs = CaptureDisplayTabs() };

            // Legacy profiles have one set of monitor assignments. Keep unavailable
            // names through migration so a reconnect can still find them.
            if (old is not null && displays.Count == 1)
                foreach (var tab in profile.Tabs) tab.Display = null;
            if (Config.DisplayLayoutProfiles.Count >= 12)
                Config.DisplayLayoutProfiles.RemoveAt(0);
            Config.DisplayLayoutProfiles.Add(profile);
        }

        var byTab = profile.Tabs.ToDictionary(tab => tab.TabId);
        foreach (var tab in Config.Workspaces)
        {
            if (byTab.TryGetValue(tab.Id, out var layout))
            {
                layout.Apply(tab);
                RestoreDisplaySlots(tab, layout);
            }
            else if (tab.PresentationDisplay is { } display && (displays.Count == 1 || !displays.Contains(display)))
                tab.PresentationDisplay = null;
        }
        Config.ActiveDisplayLayout = topology;
        if (profile != Config.DisplayLayoutProfiles[^1])
        {
            Config.DisplayLayoutProfiles.Remove(profile);
            Config.DisplayLayoutProfiles.Add(profile);
        }
        RaiseStructureChanged();
        RequestSave();
    }

    private List<DisplayTabLayout> CaptureDisplayTabs()
    {
        var roles = Panels.Select(panel => (panel.WorkspaceId, panel.Id, Slot: panel.LayoutSlot))
            .Concat(Pending.Select(panel => (panel.WorkspaceId, panel.Id, Slot: panel.Order)))
            .Where(role => role.Slot is >= 0 and < WorkspaceConfig.MaxCapacity).ToLookup(role => role.WorkspaceId);
        return Config.Workspaces.Select(tab =>
        {
            var layout = DisplayTabLayout.Capture(tab);
            layout.PanelSlots = roles[tab.Id].DistinctBy(role => role.Id).ToDictionary(role => role.Id, role => role.Slot);
            return layout;
        }).ToList();
    }

    private void RestoreDisplaySlots(WorkspaceConfig tab, DisplayTabLayout layout)
    {
        if (layout.PanelSlots is not { } slots) return;
        var live = PanelsIn(tab).ToArray();
        var free = new SortedSet<int>(Enumerable.Range(0, WorkspaceConfig.MaxCapacity));
        var positioned = new HashSet<string>();
        tab.LayoutSlotCount = Math.Clamp(layout.SlotCount, 0, WorkspaceConfig.MaxCapacity);
        foreach (var panel in live)
        {
            if (slots.TryGetValue(panel.Id, out var slot) && free.Remove(slot))
            {
                AssignLayoutSlot(panel, tab, slot);
                positioned.Add(panel.Id);
            }
        }
        foreach (var panel in live.Where(panel => !positioned.Contains(panel.Id)))
            AssignLayoutSlot(panel, tab, TakeSlot(panel.LayoutSlot));
        foreach (var pending in Pending.Where(panel => panel.WorkspaceId == tab.Id))
            pending.Order = free.Count == 0 ? -1 : TakeSlot(slots.GetValueOrDefault(pending.Id, pending.Order));

        int TakeSlot(int preferred)
        {
            var slot = free.Contains(preferred) ? preferred : free.Min;
            free.Remove(slot);
            return slot;
        }
    }
}
