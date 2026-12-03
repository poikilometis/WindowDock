using System.Runtime.Serialization;

namespace WindowDock;

[DataContract]
internal sealed class WorkspaceSnapshot
{
    [DataMember] public int Version { get; init; } = 1;
    [DataMember] public string Id { get; init; } = Guid.NewGuid().ToString("N");
    [DataMember] public string Name { get; init; } = "";
    [DataMember] public long CreatedUtc { get; init; } = DateTime.UtcNow.Ticks;
    [DataMember] public string SelectedTab { get; init; } = "";
    [DataMember] public List<WorkspaceConfig> Tabs { get; init; } = [];
    [DataMember] public List<SavedPanel> Panels { get; init; } = [];
    [DataMember] public List<WindowRule> Rules { get; init; } = [];
}

internal static class WorkspaceSnapshots
{
    private static string DirectoryPath => Path.Combine(Store.DirectoryPath, "workspace-snapshots");

    internal static IReadOnlyList<WorkspaceSnapshot> List()
    {
        if (!Directory.Exists(DirectoryPath)) return [];
        var snapshots = new List<WorkspaceSnapshot>();
        foreach (var path in Directory.EnumerateFiles(DirectoryPath, "*.json"))
        {
            try
            {
                if (Store.Read<WorkspaceSnapshot>(path) is { } snapshot && Valid(snapshot, Path.GetFileNameWithoutExtension(path)))
                    snapshots.Add(snapshot);
                else Store.Log("Invalid workspace snapshot: " + Path.GetFileName(path));
            }
            catch (Exception exception) when (exception is IOException or InvalidDataException or SerializationException or
                System.Xml.XmlException or UnauthorizedAccessException)
            {
                Store.Log("Workspace snapshot: " + exception.Message);
            }
        }
        return snapshots.OrderByDescending(snapshot => snapshot.CreatedUtc).ToArray();
    }

    internal static void Save(WorkspaceSnapshot snapshot)
    {
        if (!Valid(snapshot, snapshot.Id)) throw new InvalidOperationException(L10n.Get("Snapshots.InvalidSnapshot"));
        Store.Write(Path.Combine(DirectoryPath, snapshot.Id + ".json"), snapshot);
    }

    private static bool Valid(WorkspaceSnapshot snapshot, string id)
    {
        if (snapshot.Version != 1 || snapshot.Id != id || !Guid.TryParseExact(id, "N", out _) ||
            string.IsNullOrWhiteSpace(snapshot.Name) || snapshot.Name.Length > 48 ||
            snapshot.CreatedUtc <= 0 || snapshot.CreatedUtc > DateTime.MaxValue.Ticks ||
            snapshot.Tabs is not { Count: > 0 } || snapshot.Panels is null || snapshot.Rules is null)
            return false;
        var tabs = new HashSet<string>();
        return snapshot.Tabs.All(tab => tab is not null && !string.IsNullOrWhiteSpace(tab.Id) && tabs.Add(tab.Id)) &&
            snapshot.Panels.All(panel => panel is not null && !string.IsNullOrWhiteSpace(panel.Id) && tabs.Contains(panel.WorkspaceId)) &&
            snapshot.Panels.DistinctBy(panel => panel.Id).Count() == snapshot.Panels.Count &&
            snapshot.Rules.All(rule => rule is not null && !string.IsNullOrEmpty(rule.Id));
    }
}

internal sealed record SnapshotTabDiff(WorkspaceConfig? Before, WorkspaceConfig? After, string State,
    IReadOnlyList<SavedPanel> CurrentPanels, IReadOnlyList<SavedPanel> SavedPanels,
    IReadOnlyList<WindowRule> CurrentRules, IReadOnlyList<WindowRule> SavedRules)
{
    internal string Title => After?.Name ?? Before?.Name ?? "";
}

internal sealed partial class WorkspaceSession
{
    private List<SavedPanel> SnapshotPanels()
    {
        var tabs = Config.Workspaces.Select(tab => tab.Id).ToHashSet();
        return Panels.Select(panel => panel.Capture()).Concat(Pending)
            .Where(panel => tabs.Contains(panel.WorkspaceId)).DistinctBy(panel => panel.Id).ToList();
    }

    internal WorkspaceSnapshot CaptureWorkspaceSnapshot(string name) => GroupPersistence.Clone(new WorkspaceSnapshot
    {
        Name = name.Trim(), SelectedTab = SelectedWorkspace, Tabs = Config.Workspaces, Panels = SnapshotPanels(), Rules = Config.Rules
    });

    internal IReadOnlyList<SnapshotTabDiff> CompareWorkspaceSnapshot(WorkspaceSnapshot snapshot)
    {
        var liveRoles = SnapshotPanels().ToLookup(panel => panel.WorkspaceId);
        var savedRoles = snapshot.Panels.ToLookup(panel => panel.WorkspaceId);
        var liveRules = Config.Rules.ToLookup(rule => rule.WorkspaceId);
        var savedRules = snapshot.Rules.ToLookup(rule => rule.WorkspaceId);
        var tabsById = Config.Workspaces.ToDictionary(tab => tab.Id);
        var savedIds = snapshot.Tabs.Select(tab => tab.Id).ToHashSet();
        return snapshot.Tabs.Select(tab => Difference(tabsById.GetValueOrDefault(tab.Id), tab))
            .Concat(Config.Workspaces.Where(tab => !savedIds.Contains(tab.Id)).Select(tab => Difference(tab, null)))
            .ToArray();

        SnapshotTabDiff Difference(WorkspaceConfig? before, WorkspaceConfig? after)
        {
            var current = liveRoles[before?.Id ?? ""].OrderBy(panel => panel.Order).ToArray();
            var saved = savedRoles[after?.Id ?? ""].OrderBy(panel => panel.Order).ToArray();
            var beforeRules = liveRules[before?.Id ?? ""].ToArray();
            var afterRules = savedRules[after?.Id ?? ""].ToArray();
            var state = before is null ? "Added" : after is null ? "Removed" :
                Store.Serialize(before).AsSpan().SequenceEqual(Store.Serialize(after)) &&
                current.Select(RoleShape).SequenceEqual(saved.Select(RoleShape)) &&
                Store.Serialize(beforeRules).AsSpan().SequenceEqual(Store.Serialize(afterRules)) ? "Same" : "Modified";
            return new(before, after, state, current, saved, beforeRules, afterRules);
        }

        static (string Id, string Caption, int Order, SurfaceStyle Style) RoleShape(SavedPanel panel) =>
            (panel.Id, SnapshotCaption(panel), panel.Order, panel.Style);
    }

    internal static string SnapshotCaption(SavedPanel panel) =>
        new[] { panel.Alias, panel.Title, panel.ProcessName }.FirstOrDefault(text => !string.IsNullOrWhiteSpace(text)) ?? "";

    internal void RestoreWorkspaceSnapshot(WorkspaceSnapshot source, string? tabId, IReadOnlySet<string> displays)
    {
        var snapshot = GroupPersistence.Clone(source);
        var tabs = snapshot.Tabs.Where(tab => tabId is null || tab.Id == tabId).ToList();
        if (tabs.Count == 0) return;
        var tabIds = tabs.Select(tab => tab.Id).ToHashSet();
        var desired = snapshot.Panels.Where(panel => tabIds.Contains(panel.WorkspaceId)).OrderBy(panel => panel.Order).ToArray();
        var existingPanels = Panels.ToDictionary(panel => panel.Id);
        var kept = new Dictionary<string, RuntimePanel>();
        foreach (var role in desired)
            if (existingPanels.TryGetValue(role.Id, out var panel)) kept.Add(role.Id, panel);
        var used = kept.Values.ToHashSet();
        // A window can be released and reattached with a new role ID since the snapshot.
        var liveWindows = Panels.Where(panel => !used.Contains(panel)).ToLookup(panel => WindowMatching.Identity(panel.Record));
        foreach (var role in desired.Where(role => !kept.ContainsKey(role.Id) && role.ProcessStartTicks != 0))
        {
            var matches = liveWindows[$"{role.ProcessId}:{role.ProcessStartTicks}:{role.Handle}"]
                .Where(panel => !used.Contains(panel)).Take(2).ToArray();
            if (matches.Length != 1) continue;
            var panel = matches[0];
            kept.Add(role.Id, panel);
            used.Add(panel);
        }
        foreach (var tab in tabs)
            foreach (var role in desired.Where(role => role.WorkspaceId == tab.Id && kept.ContainsKey(role.Id))
                .Skip(Math.Clamp(tab.Capacity, 1, WorkspaceConfig.MaxCapacity)).ToArray())
            {
                used.Remove(kept[role.Id]);
                kept.Remove(role.Id);
            }
        var desiredIds = desired.Select(role => role.Id).Concat(used.Select(panel => panel.Id)).ToHashSet();
        var extra = Panels.Where(panel => !used.Contains(panel) && (tabId is null || tabIds.Contains(panel.WorkspaceId))).ToArray();
        var previousTabs = Config.Workspaces.ToArray();
        var origins = used.Select(panel => panel.WorkspaceId).Distinct().ToArray();

        using var update = BeginUpdate();
        Checkpoint(L10n.Get("Snapshots.Restore"), includeRules: true);
        ReleasePanels(extra, checkpoint: false);
        Pending.RemoveAll(panel => tabId is null || tabIds.Contains(panel.WorkspaceId) || desiredIds.Contains(panel.Id));
        foreach (var tab in tabs)
        {
            if (tab.PresentationDisplay is { Length: > 0 } display && !displays.Contains(display)) tab.PresentationDisplay = null;
            tab.ActivePanelId = LiveId(tab.ActivePanelId);
            tab.PinnedPanelId = LiveId(tab.PinnedPanelId);
            tab.StackPanelId = LiveId(tab.StackPanelId);
            if (tab.CustomLayout?.Validate() == false) tab.CustomLayout = null;
            if (tab.CustomLayout is not null)
                foreach (var area in tab.CustomLayout.Leaves()) area.PanelId = LiveId(area.PanelId);
        }
        if (tabId is null)
        {
            Config.Workspaces = tabs;
            Config.Rules = snapshot.Rules;
        }
        else
        {
            var index = Config.Workspaces.FindIndex(tab => tab.Id == tabId);
            if (index >= 0) Config.Workspaces[index] = tabs[0]; else Config.Workspaces.Add(tabs[0]);
            RestoreTabRules(snapshot.Rules, tabId);
        }
        Config.Validate();

        var unreleased = extra.Where(Panels.Contains).GroupBy(panel => panel.WorkspaceId).ToArray();
        foreach (var group in unreleased)
        {
            var before = previousTabs.FirstOrDefault(tab => tab.Id == group.Key);
            var fallback = NewWorkspace(L10n.Get("Snapshots.UnreleasedTab"), before, checkpoint: false);
            fallback.Capacity = WorkspaceConfig.MaxCapacity;
            int slot = 0;
            foreach (var panel in group)
            {
                Backend.Reassign(panel.Record, fallback.Id);
                panel.WorkspaceId = fallback.Id;
                AssignLayoutSlot(panel, fallback, slot++);
            }
        }

        var reconnect = new HashSet<string>();
        var unmatchedLiveIds = Panels.Where(panel => !used.Contains(panel)).Select(panel => panel.Id).ToHashSet();
        var occupiedSlots = tabs.ToDictionary(tab => tab.Id, _ => new HashSet<int>());
        foreach (var role in desired)
        {
            var tab = Config.Workspaces.Single(item => item.Id == role.WorkspaceId);
            if (kept.TryGetValue(role.Id, out var panel))
            {
                Backend.Reassign(panel.Record, tab.Id);
                panel.WorkspaceId = tab.Id;
                // Preserve current live session identifiers and terminal routing through a layout rollback.
                panel.Alias = role.Alias ?? "";
                panel.Style = role.Style;
                var occupied = occupiedSlots[tab.Id];
                var slot = role.Order is >= 0 and < WorkspaceConfig.MaxCapacity && !occupied.Contains(role.Order)
                    ? role.Order : Enumerable.Range(0, WorkspaceConfig.MaxCapacity).First(index => !occupied.Contains(index));
                occupied.Add(slot);
                AssignLayoutSlot(panel, tab, slot);
            }
            else if (!unmatchedLiveIds.Contains(role.Id))
            {
                role.LastSeenUtc = DateTime.UtcNow.Ticks;
                Pending.Add(role);
                reconnect.Add(role.Id);
            }
        }
        foreach (var origin in origins.Where(origin => !tabIds.Contains(origin))) ClearLayoutIfEmpty(origin);
        SelectedWorkspace = tabId ?? (tabIds.Contains(snapshot.SelectedTab) ? snapshot.SelectedTab : tabs[0].Id);
        focusedPanel = null;
        if (reconnect.Count > 0) RestorePendingWindows(reconnect);
        Status = L10n.Format(unreleased.Length == 0 ? "Snapshots.Restored" : "Snapshots.RestoredWithUnreleased", snapshot.Name);
        RaiseStructureChanged();
        RequestSave();

        string? LiveId(string? id) => id is not null && kept.TryGetValue(id, out var panel) ? panel.Id : id;
    }

    private void RestoreTabRules(IReadOnlyList<WindowRule> rules, string tabId)
    {
        bool IsScoped(WindowRule rule) => !rule.Exclude && rule.WorkspaceId == tabId;
        var savedIds = rules.Where(IsScoped).Select(rule => rule.Id).ToHashSet();
        savedIds.ExceptWith(Config.Rules.Where(rule => rule.Exclude).Select(rule => rule.Id));
        var remaining = Config.Rules.Where(rule => !IsScoped(rule) && (rule.Exclude || !savedIds.Contains(rule.Id))).ToList();
        var byId = remaining.DistinctBy(rule => rule.Id).ToDictionary(rule => rule.Id);
        // Keep the precedence of restored capture rules relative to other rules still present.
        WindowRule? next = null;
        for (var index = rules.Count - 1; index >= 0; index--)
        {
            var rule = rules[index];
            if (savedIds.Contains(rule.Id))
            {
                remaining.Insert(next is null ? remaining.Count : remaining.IndexOf(next), rule);
                next = rule;
            }
            else if (byId.TryGetValue(rule.Id, out var current)) next = current;
        }
        Config.Rules = remaining;
    }
}
