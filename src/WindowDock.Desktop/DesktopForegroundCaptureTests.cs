using System.Runtime.Versioning;
using Avalonia;
using Avalonia.Automation;
using Avalonia.Controls;
using Avalonia.Controls.ApplicationLifetimes;
using Avalonia.Interactivity;
using Avalonia.VisualTree;

namespace WindowDock;

[SupportedOSPlatform("windows")]
internal static class DesktopForegroundCaptureTests
{
    internal static async Task RunAsync(MainWindow main)
    {
        var session = main.Session;
        var originalTab = session.SelectedWorkspace;
        var target = session.NewWorkspace("Foreground capture fixture");
        var window = await DesktopSelfTest.SubjectAsync(main, "foreground-" + Guid.NewGuid().ToString("N")[..8]);
        var rule = WindowRule.Create(target.Id);
        rule.TitlePattern = window.Title;
        rule.Link = true;
        session.Config.Rules.Add(rule);
        ForegroundCaptureWindow? editor = null;
        try
        {
            var desktop = (IClassicDesktopStyleApplicationLifetime)Application.Current!.ApplicationLifetime!;
            var host = main.TryGetPlatformHandle()!.Handle;
            Native.SetForegroundWindow(window.Handle);
            if (Native.GetForegroundWindow() == window.Handle)
                Native.SendMessageTimeout(host, 0x0312, DockShortcuts.CaptureForeground, 0, 2, 1000, out _);
            else
                main.TestWindowEvent(new("hotkey", window.Handle.ToInt64(), DockShortcuts.CaptureForeground));
            for (var attempt = 0; attempt < 20 && editor is null; attempt++)
            {
                await Task.Delay(25);
                editor = desktop.Windows.OfType<ForegroundCaptureWindow>().FirstOrDefault(candidate => candidate.IsVisible);
            }
            DesktopSelfTest.Check(editor is not null, "The active-window hotkey did not open the destination chooser.");
            DesktopSelfTest.Snapshot(editor!, "avalonia-foreground-capture.png");
            editor!.GetVisualDescendants().OfType<Button>()
                .Single(button => AutomationProperties.GetName(button) == L10n.Get("ForegroundCapture.Add"))
                .RaiseEvent(new RoutedEventArgs(Button.ClickEvent));
            await Task.Delay(100);
            DesktopSelfTest.Check(session.Panels.SingleOrDefault(panel => panel.Record.Hwnd == window.Handle) is
                { Record.Linked: true, LayoutSlot: 0 } captured && captured.WorkspaceId == target.Id,
                "The chooser lost the original HWND, target tab, first slot, or link mode.");
            DesktopSelfTest.Pass("Foreground capture keeps its original HWND through the chooser and applies the preferred tab and link mode.");
        }
        finally
        {
            if (editor is { IsVisible: true }) editor.Close(false);
            session.Config.Rules.Remove(rule);
            session.CloseWorkspace(target);
            session.SelectedWorkspace = originalTab;
        }
        await DisplayProfileAsync(main, window);
    }

    private static async Task DisplayProfileAsync(MainWindow main, WindowCandidate window)
    {
        var session = main.Session;
        var originalTopology = session.Config.ActiveDisplayLayout;
        var originalTab = session.SelectedWorkspace;
        var screen = main.Screens.Primary ?? throw new InvalidOperationException("The display test requires a primary screen.");
        var target = session.NewWorkspace("Display profile fixture");
        var panel = session.Attach(window, target);
        var shell = main.TryGetPlatformHandle()!.Handle;
        const string secondary = "Fixture dock display";
        const string laptop = "Fixture laptop";
        var laptopDisplays = new HashSet<string> { laptop };
        var laptopTopology = WorkspaceSession.DisplayProfileKey(laptopDisplays);
        var linkedTopology = "";
        var linkedDisplay = "";
        try
        {
            main.PresentWorkspace(target, screen);
            linkedDisplay = target.PresentationDisplay;
            var linkedDisplays = new HashSet<string> { linkedDisplay, secondary };
            linkedTopology = WorkspaceSession.DisplayProfileKey(linkedDisplays);
            session.SwitchDisplayLayout(linkedTopology, linkedDisplays);
            target.Layout = "master";
            target.MasterRatio = .71;
            main.TestRefresh();
            await Task.Delay(150);
            var detached = main.TestWorkspaceWindow(target.Id);
            DesktopSelfTest.Check(detached is not null && Native.GetWindow(panel.Record.Hwnd, 4) == detached.Handle,
                "The connected display layout did not move its live panel to the separate host.");

            session.SwitchDisplayLayout(laptopTopology, laptopDisplays);
            session.SelectedWorkspace = target.Id;
            await Task.Delay(150);
            DesktopSelfTest.Check(main.TestWorkspaceWindow(target.Id) is null && Native.GetWindow(panel.Record.Hwnd, 4) == shell,
                "The laptop layout did not return its live panel to the main host.");
            target.MasterRatio = .53;

            session.SwitchDisplayLayout(linkedTopology, linkedDisplays);
            await Task.Delay(150);
            detached = main.TestWorkspaceWindow(target.Id);
            DesktopSelfTest.Check(detached is not null && Native.GetWindow(panel.Record.Hwnd, 4) == detached.Handle &&
                target.MasterRatio == .71, "The dock profile did not restore its detached host and independent proportions.");

            var profiles = new DisplayProfilesWindow(session.Config.DisplayLayoutProfiles, linkedTopology);
            var dialog = main.ShowEditorAsync(profiles);
            try
            {
                await Task.Delay(90);
                DesktopSelfTest.Snapshot(profiles, "avalonia-display-profiles.png");
            }
            finally { profiles.Close(false); await dialog; }
            DesktopSelfTest.Pass("A display topology change regroups and reopens the same live HWND with its dock proportions.");
        }
        finally
        {
            session.CloseWorkspace(target);
            if (!string.IsNullOrEmpty(originalTopology))
                session.SwitchDisplayLayout(originalTopology, new HashSet<string> { linkedDisplay });
            session.Config.DisplayLayoutProfiles.RemoveAll(profile => profile.Topology == linkedTopology || profile.Topology == laptopTopology);
            session.SelectedWorkspace = originalTab;
            session.Save();
        }
    }
}
