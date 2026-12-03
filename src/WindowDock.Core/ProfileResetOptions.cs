namespace WindowDock;

[Flags]
internal enum ProfileResetOptions
{
    None = 0,
    Layout = 1 << 0,
    Startup = 1 << 1,
    PendingWindows = 1 << 2,
    SavedWindows = 1 << 3,
    Projects = 1 << 4,
    Rules = 1 << 5,
    Appearance = 1 << 6,
    Preferences = 1 << 7,
    AgentData = 1 << 8,
    TerminalHistory = 1 << 9,
    Snapshots = 1 << 10,
    Diagnostics = 1 << 11,
    All = Layout | Startup | PendingWindows | SavedWindows | Projects | Rules | Appearance |
        Preferences | AgentData | TerminalHistory | Snapshots | Diagnostics
}

internal static class ProfileResetState
{
    internal static (AppConfig Config, GroupState Groups) Reset(AppConfig config, GroupState groups,
        ProfileResetOptions options, IReadOnlySet<string>? pendingIds = null)
    {
        if ((options & ~ProfileResetOptions.All) != 0) throw new ArgumentOutOfRangeException(nameof(options));
        if (options == ProfileResetOptions.None) return (config, groups);
        var defaults = AppConfig.Default();
        if (options == ProfileResetOptions.All)
        {
            defaults.Validate();
            return (defaults, new());
        }

        config = GroupPersistence.Clone(config);
        config.Validate();
        groups = GroupPersistence.Clone(groups);
        groups.Panels ??= [];
        groups.Panels.RemoveAll(panel => panel is null);
        groups.Suppressed ??= [];

        if (options.HasFlag(ProfileResetOptions.SavedWindows))
            ForgetWindows(config, groups, forgetAll: true, pendingIds: null);
        else if (options.HasFlag(ProfileResetOptions.PendingWindows))
            ForgetWindows(config, groups, forgetAll: false, pendingIds);
        if (options.HasFlag(ProfileResetOptions.Layout)) ResetLayout(config, groups, defaults);

        if (options.HasFlag(ProfileResetOptions.Startup))
        {
            config.ReopenTerminal = false;
            foreach (var project in config.Projects) project.RestoreOnStartup = false;
            foreach (var shortcut in config.RecoveryShortcuts) shortcut.ReopenOnStartup = false;
        }
        if (options.HasFlag(ProfileResetOptions.Projects))
        {
            config.Projects.Clear();
            config.RecoveryShortcuts.Clear();
            foreach (var panel in groups.Panels)
            {
                panel.ProjectId = panel.CommandId = "";
                panel.RecoveryShortcutId = null;
            }
        }
        if (options.HasFlag(ProfileResetOptions.Rules))
        {
            config.Rules.Clear();
            config.AutomaticRules = defaults.AutomaticRules;
            config.Magnet = defaults.Magnet;
        }
        if (options.HasFlag(ProfileResetOptions.Appearance)) ResetAppearance(config, groups, defaults);
        if (options.HasFlag(ProfileResetOptions.Preferences)) ResetPreferences(config, defaults);
        if (options.HasFlag(ProfileResetOptions.AgentData)) ResetAgentData(config, groups);
        if (options.HasFlag(ProfileResetOptions.TerminalHistory))
            foreach (var panel in groups.Panels) panel.KeepTerminalHistory = false;
        return (config, groups);
    }

    private static void ForgetWindows(AppConfig config, GroupState groups, bool forgetAll, IReadOnlySet<string>? pendingIds)
    {
        var forgotten = groups.Panels.Where(panel => forgetAll || pendingIds?.Contains(panel.Id) == true).ToArray();
        if (!forgetAll && forgotten.Length == 0) return;
        var ids = forgotten.Select(panel => panel.Id).ToHashSet();
        groups.Panels.RemoveAll(panel => ids.Contains(panel.Id));
        foreach (var profile in config.DisplayLayoutProfiles)
            foreach (var tab in profile.Tabs)
                tab.ForgetPanels(ids, forgetAll);
        // Automatic capture must not undo an explicit reset as the old windows return to the desktop.
        groups.Suppressed = groups.Suppressed.Concat(forgotten.Where(panel => panel.Handle != 0 &&
                panel.ProcessId > 0 && panel.ProcessStartTicks > 0)
            .Select(panel => $"{panel.ProcessId}:{panel.ProcessStartTicks}:{panel.Handle}"))
            .Distinct().TakeLast(1000).ToList();
        foreach (var tab in config.Workspaces)
        {
            if (WasForgotten(tab.ActivePanelId)) tab.ActivePanelId = null;
            if (WasForgotten(tab.PinnedPanelId)) tab.PinnedPanelId = null;
            if (WasForgotten(tab.StackPanelId)) tab.StackPanelId = null;
            if (forgetAll) tab.LayoutSlotCount = 0;
            if (tab.CustomLayout is not null)
                foreach (var area in tab.CustomLayout.Leaves())
                    if (WasForgotten(area.PanelId)) area.PanelId = null;
        }

        bool WasForgotten(string? id) => forgetAll || id is not null && ids.Contains(id);
    }

    private static void ResetLayout(AppConfig config, GroupState groups, AppConfig defaults)
    {
        config.WindowX = defaults.WindowX;
        config.WindowY = defaults.WindowY;
        config.WindowWidth = defaults.WindowWidth;
        config.WindowHeight = defaults.WindowHeight;
        config.Maximized = defaults.Maximized;
        config.DisplayPlacements.Clear();
        config.DisplayLayoutProfiles.Clear();
        config.ActiveDisplayLayout = null;

        var defaultTab = defaults.Workspaces[0];
        var panelsByTab = groups.Panels.ToLookup(panel => panel.WorkspaceId);
        foreach (var tab in config.Workspaces)
        {
            tab.Layout = defaultTab.Layout;
            tab.Columns = defaultTab.Columns;
            tab.MasterRatio = defaultTab.MasterRatio;
            tab.PrimaryRatio = defaultTab.PrimaryRatio;
            tab.DualRatio = defaultTab.DualRatio;
            tab.ColumnWeights.Clear();
            tab.RowWeights.Clear();
            tab.CustomLayout = null;
            tab.PresentationDisplay = tab.VirtualDesktop = null;
            tab.ActivePanelId = tab.PinnedPanelId = tab.StackPanelId = null;
            var slot = 0;
            foreach (var panel in panelsByTab[tab.Id].OrderBy(panel => panel.Order < 0 ? int.MaxValue : panel.Order))
            {
                panel.Order = slot < WorkspaceConfig.MaxCapacity ? slot : -1;
                panel.ActivatedUtc = 0;
                slot++;
            }
            tab.LayoutSlotCount = Math.Min(slot, WorkspaceConfig.MaxCapacity);
        }
    }

    private static void ResetAppearance(AppConfig config, GroupState groups, AppConfig defaults)
    {
        config.ThemeId = defaults.ThemeId;
        config.WindowStyle = config.HeaderStyle = config.TabStyle = null;
        var defaultTab = defaults.Workspaces[0];
        foreach (var tab in config.Workspaces)
        {
            tab.BackgroundMode = defaultTab.BackgroundMode;
            tab.BackgroundColor = defaultTab.BackgroundColor;
            tab.BackgroundPath = defaultTab.BackgroundPath;
            tab.TabStyle = null;
        }
        foreach (var panel in groups.Panels) panel.Style = null;
    }

    private static void ResetPreferences(AppConfig config, AppConfig defaults)
    {
        config.HoverScroll = defaults.HoverScroll;
        config.MinWidth = defaults.MinWidth;
        config.MinHeight = defaults.MinHeight;
        config.Shortcuts.Clear();
        config.SleepMode = defaults.SleepMode;
        config.AgentNotifications = defaults.AgentNotifications;
        config.NotifyOnCompletion = defaults.NotifyOnCompletion;
        config.RestoreGroups = defaults.RestoreGroups;
        config.WorkspaceMcpEnabled = false;
        config.OllamaModel = null;
    }

    private static void ResetAgentData(AppConfig config, GroupState groups)
    {
        config.LastHookProject = null;
        config.RememberAgentSessions = false;
        config.TrackClaudeCloud = false;
        config.CloudCopilotRepositories = null;
        foreach (var command in config.Projects.SelectMany(project => project.Commands)) command.ResumeSessionKey = null;
        foreach (var panel in groups.Panels)
        {
            panel.AgentId = "";
            panel.HookSessions = [];
            panel.AgentSessions = null;
            panel.TerminalTargets = null;
        }
    }
}
