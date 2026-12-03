using WindowDock;

namespace WindowDock.Tests;

internal static partial class Program
{
    private static void ForegroundCaptureAndDisplayProfiles()
    {
        var backend = new FakeBackend();
        using var session = Session(backend, 3);
        var occupied = session.Current;
        var gap = session.Attach(Candidate(3901));
        session.Attach(Candidate(3902));
        session.ReleasePanels([gap]);
        var linked = session.NewWorkspace("Browser links");
        var capture = session.ForegroundCaptureTargets();
        Check(capture.Single(target => target.Tab == occupied).Slot == 0,
            "The foreground capture chooser ignored the first available layout slot.");
        var window = Candidate(3903, "Browser first");
        var reused = Candidate(3903, "Browser first");
        reused.ProcessStartTicks++;
        Check(WorkspaceSession.SameCaptureWindow(window, Candidate(3903, "Browser new title")) &&
            !WorkspaceSession.SameCaptureWindow(window, reused), "Foreground capture accepted a reused window handle.");

        var rule = WindowRule.Create(linked.Id);
        rule.TitlePattern = "Browser";
        rule.Link = true;
        session.Config.Rules.Add(rule);
        Check(session.PreviewCapture([window], new()).Single() is { Linked: true } preview && preview.Tab == linked.Name &&
            !session.PreviewCapture([window], new(UseRules: false)).Single().Linked,
            "Bulk preview ignored link mode or applied it with rules turned off.");
        Check(session.Collect([window]) == 1 && session.Panels.Single(panel => panel.Record.Hwnd == window.Handle).Record.Linked &&
            session.LastCapture.Single().Linked, "Bulk capture embedded a link-only application.");
        session.Config.AutomaticRules = true;
        var later = Candidate(3904, "Browser auto");
        backend.Candidates.Add(later);
        session.Poll();
        Check(session.Panels.Single(panel => panel.Record.Hwnd == later.Handle).Record.Linked,
            "Automatic capture embedded a link-only application.");
        var template = WorkspaceTemplates.Create(session.Config);
        Check(WorkspaceTemplates.Map(template, new Dictionary<string, string>(), new HashSet<string>(), enableRules: true).Rules.Single().Link,
            "Portable templates lost link mode.");

        var laptop = new HashSet<string> { "Built-in" };
        var dock = new HashSet<string> { "Built-in", "Dock display" };
        var laptopKey = WorkspaceSession.DisplayProfileKey(laptop);
        var dockKey = WorkspaceSession.DisplayProfileKey(dock);
        Check(dockKey == WorkspaceSession.DisplayProfileKey(dock.Reverse()) && laptopKey != dockKey,
            "A display layout profile depended on monitor enumeration order.");
        session.SwitchDisplayLayout(dockKey, dock);
        linked.PresentationDisplay = "Dock display";
        var dockOrder = session.PanelsIn(linked).ToArray();
        linked.Layout = "custom";
        linked.CustomLayout = SplitArea.Create(dockOrder.Select(panel => panel.Id).ToArray());
        linked.CustomLayout.Ratio = .73;
        linked.MasterRatio = .66;
        session.ActiveDisplayLayoutProfile!.Name = "Desk";
        session.SwitchDisplayLayout(laptopKey, laptop);
        Check(linked.PresentationDisplay is null && session.Config.ActiveDisplayLayout == laptopKey,
            "Disconnecting the dock left a tab assigned to a separate monitor.");
        linked.Layout = "grid";
        linked.Columns = 1;
        linked.MasterRatio = .51;
        session.SwapPanels(dockOrder[0], dockOrder[1]);
        session.SwitchDisplayLayout(dockKey, dock);
        Check(session.ActiveDisplayLayoutProfile!.Name == "Desk" && linked.PresentationDisplay == "Dock display" &&
            linked.Layout == "custom" && linked.CustomLayout is { Ratio: .73 } && linked.MasterRatio == .66 &&
            session.PanelsIn(linked).SequenceEqual(dockOrder),
            "Reconnecting the dock did not restore its monitor assignment and layout proportions.");
        session.SwitchDisplayLayout(laptopKey, laptop);
        Check(linked.Layout == "grid" && linked.Columns == 1 && linked.MasterRatio == .51 && linked.PresentationDisplay is null &&
            session.PanelsIn(linked).SequenceEqual(dockOrder.Reverse()),
            "The laptop layout was overwritten by edits to the dock layout.");
        session.Save();
        var persisted = Store.Read<AppConfig>(Store.ConfigPath)!;
        persisted.Validate();
        Check(persisted.DisplayLayoutProfiles.Count == 2 && persisted.ActiveDisplayLayout == laptopKey &&
            persisted.DisplayLayoutProfiles.Single(profile => profile.Topology == dockKey).Tabs.Single(tab => tab.TabId == linked.Id)
                .CustomLayout is { Ratio: .73 }, "Named profiles did not survive a save and reload.");
        var (reset, _) = ProfileResetState.Reset(persisted, new(), ProfileResetOptions.Layout);
        Check(reset.DisplayLayoutProfiles.Count == 0 && reset.ActiveDisplayLayout is null,
            "Profile layout cleanup left older display assignments and proportions.");
        report.Add("PASS foreground capture slot selection and identity checks, rule link mode, and independent laptop and dock profiles.");
    }
}
