using WindowDock;

namespace WindowDock.Tests;

internal static partial class Program
{
    private static void ProfileResetStateFeatures()
    {
        var defaults = AppConfig.Default();
        var config = AppConfig.Default();
        config.Validate();
        var tab = config.Workspaces[0];
        var second = WorkspaceConfig.Create("Work");
        config.Workspaces.Add(second);
        config.SelectedWorkspace = second.Id;
        var project = ProjectProfile.Create(tab.Id);
        project.RestoreOnStartup = true;
        var command = ProjectCommand.Create();
        command.ResumeSessionKey = "codex:example";
        project.Commands.Add(command);
        config.Projects.Add(project);
        config.RecoveryShortcuts.Add(new RecoveryShortcut
        {
            Id = "shortcut",
            ProcessName = "terminal",
            ClassName = "fixture",
            Path = Path.Combine(root, "fixture.lnk"),
            ReopenOnStartup = true
        });
        config.Rules.Add(WindowRule.Create(tab.Id));
        config.AutomaticRules = false;
        config.Magnet = config.ReopenTerminal = config.Maximized = true;
        config.RememberAgentSessions = config.AgentNotifications = config.NotifyOnCompletion = true;
        config.LastHookProject = root;
        config.HoverScroll = config.RestoreGroups = false;
        config.WindowX = 555;
        config.WindowY = 777;
        config.WindowWidth = 1600;
        config.WindowHeight = 1000;
        config.MinWidth = 600;
        config.MinHeight = 660;
        config.SleepMode = "open";
        config.Shortcuts[1] = "Ctrl+A";
        config.ThemeId = "beams";
        config.WindowStyle = config.HeaderStyle = config.TabStyle = new SurfaceStyle { Fill = "solid" };
        config.DisplayPlacements.Add(new() { Topology = "fixture", Width = 1000, Height = 800 });
        tab.BackgroundMode = "image";
        tab.BackgroundPath = "image.png";
        tab.BackgroundColor = 222;
        tab.TabStyle = new SurfaceStyle { Fill = "gradient" };
        tab.Layout = "custom";
        tab.Columns = 4;
        tab.Capacity = 20;
        tab.LayoutSlotCount = 8;
        tab.ColumnWeights.Add(2);
        tab.RowWeights.Add(3);
        tab.PresentationDisplay = "secondary";
        tab.VirtualDesktop = "7e0128f2-4c90-424e-8aa1-6ba73883bd78";
        tab.ActivePanelId = "live";
        tab.PinnedPanelId = tab.StackPanelId = "pending";
        tab.CustomLayout = SplitArea.Create(["live", "pending"]);
        var group = new GroupState
        {
            Panels =
            [
                new SavedPanel
                {
                    Id = "live", WorkspaceId = tab.Id, Order = 1, ActivatedUtc = 1, LastSeenUtc = DateTime.UtcNow.Ticks,
                    ProcessName = "terminal", ClassName = "fixture", Handle = 42, ProcessId = 24, ProcessStartTicks = 1000,
                    ProjectId = project.Id, CommandId = command.Id, RecoveryShortcutId = "shortcut", AgentId = "launch",
                    HookSessions = ["codex:example"], AgentSessions = [new SavedAgentSession { Key = "codex:example" }],
                    TerminalTargets = [new TerminalTarget { Key = "codex:example", Tab = "tests" }],
                    KeepTerminalHistory = true, Style = new SurfaceStyle { Fill = "flow" }
                },
                new SavedPanel
                {
                    Id = "pending", WorkspaceId = tab.Id, Order = 7, LastSeenUtc = DateTime.UtcNow.Ticks,
                    ProcessName = "terminal", ClassName = "fixture", Handle = 43, ProcessId = 24, ProcessStartTicks = 1000
                }
            ],
            Suppressed = ["10:10:10"]
        };
        var originalConfig = Store.Serialize(config);
        var originalGroup = Store.Serialize(group);

        var layout = Reset(ProfileResetOptions.Layout);
        var grid = layout.Config.Workspaces[0];
        Check(layout.Config.Workspaces.Select(item => item.Id).SequenceEqual(config.Workspaces.Select(item => item.Id)) &&
            layout.Config.SelectedWorkspace == second.Id && layout.Config.ThemeId == "beams" && grid.BackgroundPath == "image.png",
            "Layout reset changed tab identities, selection or appearance.");
        Check(grid.Layout == "grid" && grid.CustomLayout is null && grid.Columns == 0 &&
            grid.ColumnWeights.Count == 0 && grid.RowWeights.Count == 0 && grid.Capacity == 20,
            "Layout reset did not restore grid proportions or changed the tab limit.");
        Check(grid is { PresentationDisplay: null, VirtualDesktop: null, ActivePanelId: null, PinnedPanelId: null, StackPanelId: null } &&
            layout.Config.DisplayPlacements.Count == 0 && layout.Config.WindowX == defaults.WindowX &&
            layout.Config.WindowY == defaults.WindowY && layout.Config.WindowWidth == defaults.WindowWidth &&
            layout.Config.WindowHeight == defaults.WindowHeight && !layout.Config.Maximized,
            "Layout reset retained monitor placement or remembered active/pinned positions.");
        Check(layout.Groups.Panels.Select(role => role.Order).SequenceEqual([0, 1]) &&
            layout.Groups.Panels.All(role => role.ActivatedUtc == 0) && grid.LayoutSlotCount == 2,
            "Layout reset did not compact occupied positions in stored order.");

        var startup = Reset(ProfileResetOptions.Startup);
        Check(!startup.Config.ReopenTerminal && !startup.Config.Projects.Single().RestoreOnStartup &&
            !startup.Config.RecoveryShortcuts.Single().ReopenOnStartup && startup.Config.RestoreGroups == config.RestoreGroups &&
            startup.Config.Projects.Single().Commands.Single().Id == command.Id &&
            Store.Serialize(startup.Groups).SequenceEqual(originalGroup), "Resetting startup changed roles, launch commands, or reconnect settings.");

        var pendingOnly = Reset(ProfileResetOptions.PendingWindows, "pending");
        var retained = pendingOnly.Config.Workspaces[0];
        Check(pendingOnly.Groups.Panels.Single().Id == "live" && retained.ActivePanelId == "live" &&
            retained.PinnedPanelId is null && retained.StackPanelId is null &&
            retained.CustomLayout!.Leaves().Select(area => area.PanelId).SequenceEqual(["live", null]),
            "Clearing pending windows lost a live panel or left stale layout pointers.");
        Check(Reset(ProfileResetOptions.PendingWindows).Groups.Panels.Count == 2, "Clearing with no pending IDs forgot saved windows.");
        var savedWindows = Reset(ProfileResetOptions.SavedWindows);
        Check(savedWindows.Groups.Panels.Count == 0 && savedWindows.Groups.Suppressed.SequenceEqual(["10:10:10", "24:1000:42", "24:1000:43"]) &&
            savedWindows.Config.Workspaces[0].LayoutSlotCount == 0 &&
            savedWindows.Config.Workspaces[0].CustomLayout!.Leaves().All(area => area.PanelId is null) &&
            savedWindows.Config.Projects.Count == 1, "Forgetting windows left panel bindings, affected projects, or allowed immediate automatic recapture.");

        var projects = Reset(ProfileResetOptions.Projects);
        Check(projects.Config.Projects.Count == 0 && projects.Config.RecoveryShortcuts.Count == 0 &&
            projects.Groups.Panels[0] is { ProjectId: "", CommandId: "", RecoveryShortcutId: null, AgentId: "launch" },
            "Clearing project launchers changed agent data or retained launcher references.");
        var rules = Reset(ProfileResetOptions.Rules);
        Check(rules.Config.Rules.Count == 0 && rules.Config.AutomaticRules == defaults.AutomaticRules &&
            !rules.Config.Magnet && rules.Config.ReopenTerminal, "Clearing capture rules changed startup or left magnet on.");
        var appearance = Reset(ProfileResetOptions.Appearance);
        Check(appearance.Config is { WindowStyle: null, HeaderStyle: null, TabStyle: null } &&
            appearance.Config.ThemeId == defaults.ThemeId && appearance.Config.Workspaces[0] is { TabStyle: null, Layout: "custom" } cleanTab &&
            cleanTab.BackgroundMode == "solid" && cleanTab.BackgroundPath == "" &&
            cleanTab.BackgroundColor == defaults.Workspaces[0].BackgroundColor &&
            appearance.Groups.Panels.All(role => role.Style is null), "Appearance reset failed or changed the saved layout.");
        var preferences = Reset(ProfileResetOptions.Preferences);
        Check(preferences.Config.Shortcuts.Count == 0 && preferences.Config.SleepMode is null &&
            preferences.Config.HoverScroll == defaults.HoverScroll && preferences.Config.RestoreGroups == defaults.RestoreGroups &&
            preferences.Config.MinWidth == defaults.MinWidth && preferences.Config.MinHeight == defaults.MinHeight &&
            !preferences.Config.AgentNotifications && !preferences.Config.NotifyOnCompletion && preferences.Config.RememberAgentSessions,
            "Preferences reset failed or modified stored agent conversations.");

        var agent = Reset(ProfileResetOptions.AgentData);
        Check(!agent.Config.RememberAgentSessions && agent.Config.LastHookProject is null &&
            agent.Config.Projects.Single().Commands.Single().ResumeSessionKey is null &&
            agent.Groups.Panels[0] is { AgentId: "", AgentSessions: null, TerminalTargets: null, KeepTerminalHistory: true } cleanRole &&
            cleanRole.HookSessions.Count == 0 && cleanRole.ProjectId == project.Id,
            "Agent data reset changed the launcher or terminal history or left session bindings.");
        var terminal = Reset(ProfileResetOptions.TerminalHistory);
        Check(!terminal.Groups.Panels[0].KeepTerminalHistory && terminal.Groups.Panels[0].HookSessions.Count == 1 &&
            terminal.Config.RememberAgentSessions, "Clearing terminal history changed agent bindings.");

        var full = Reset(ProfileResetOptions.All);
        Check(full.Groups.Panels.Count == 0 && full.Groups.Suppressed.Count == 0 && full.Config.Workspaces.Count == 1 &&
            full.Config.SelectedWorkspace == full.Config.Workspaces.Single().Id && full.Config.Projects.Count == 0 &&
            full.Config.Rules.Count == 0 && full.Config.ThemeId == defaults.ThemeId,
            "Full reset kept one of the stored groups or settings.");
        Check(Store.Serialize(config).SequenceEqual(originalConfig) && Store.Serialize(group).SequenceEqual(originalGroup),
            "Building a reset mutated the live configuration.");
        report.Add("PASS selective resets preserve unselected preferences and live roles, clean references, suppress released windows, and restore fresh defaults on full reset.");

        (AppConfig Config, GroupState Groups) Reset(ProfileResetOptions options, params string[] pendingIds) =>
            ProfileResetState.Reset(config, group, options, pendingIds.ToHashSet());
    }
}
