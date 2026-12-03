using Avalonia.Automation;
using Avalonia.Controls;
using Avalonia.Interactivity;
using Avalonia.VisualTree;

namespace WindowDock;

internal static class DesktopSnapshotTests
{
    internal static async Task RunAsync(MainWindow main)
    {
        var session = main.Session;
        var snapshot = session.CaptureWorkspaceSnapshot("Before refactoring");
        var target = snapshot.Tabs.First(tab => tab.Id == session.SelectedWorkspace);
        target.Layout = "custom";
        target.CustomLayout = SplitArea.Create(snapshot.Panels.Where(panel => panel.WorkspaceId == target.Id).Select(panel => panel.Id).ToArray());
        var capturedTab = session.SelectedWorkspace;
        var library = new SnapshotLibraryWindow(main, [snapshot]);
        var libraryTask = main.ShowEditorAsync(library);
        try
        {
            await Task.Delay(80);
            var handle = library.TryGetPlatformHandle()?.Handle;
            Click(library, "Snapshots.Preview");
            await Task.Delay(80);
            DesktopSelfTest.Check(library.TryGetPlatformHandle()?.Handle == handle && library.Title == snapshot.Name &&
                library.GetVisualDescendants().OfType<SnapshotLayoutPreview>().Count() == 2,
                "Snapshot preview did not open both layouts in its existing editor.");
            var scope = library.GetVisualDescendants().OfType<ComboBox>().Single();
            scope.SelectedItem = scope.Items.Cast<Choice<string>>().Single(choice => choice.Value == target.Id);
            await Task.Delay(60);
            DesktopSelfTest.Check(library.GetVisualDescendants().OfType<ListBox>().Single().ItemCount == 1,
                "Selecting a tab didn't scope the snapshot preview to that tab.");
            DesktopSelfTest.Snapshot(library, "avalonia-workspace-snapshot-preview.png");
            Click(library, "Snapshots.Restore");
            DesktopSelfTest.Check(await libraryTask.WaitAsync(TimeSpan.FromSeconds(4)) && library.Selected == snapshot && library.TabId == target.Id,
                "The snapshot editor did not confirm the requested tab and snapshot.");
        }
        finally
        {
            if (library.IsVisible) library.Close(false);
            await libraryTask;
        }

        var config = AppConfig.Default();
        config.Workspaces[0].Name = "Terminal workspace";
        config.Workspaces[0].PresentationDisplay = "original display";
        var rule = WindowRule.Create(config.Workspaces[0].Id);
        rule.DirectoryPattern = @"C:\original\*";
        config.Rules.Add(rule);
        var import = new TemplateImportWindow(WorkspaceTemplates.Create(config), [new("secondary", "Secondary display")]);
        var importTask = main.ShowEditorAsync(import);
        try
        {
            await Task.Delay(80);
            import.GetVisualDescendants().OfType<ComboBox>().Single().SelectedIndex = 1;
            var directoryLabel = L10n.Get("Snapshots.Binding.Directory") + " · " + rule.Name;
            import.GetVisualDescendants().OfType<TextBox>()
                .Single(input => AutomationProperties.GetName(input) == directoryLabel).Text = @"D:\workspace\*";
            await Task.Delay(60);
            DesktopSelfTest.Snapshot(import, "avalonia-workspace-template-import.png");
            Click(import, "Snapshots.Import");
            DesktopSelfTest.Check(await importTask.WaitAsync(TimeSpan.FromSeconds(4)) && import.Result is { } result &&
                result.Tabs.Single().PresentationDisplay == "secondary" && result.Rules.Single().DirectoryPattern == @"D:\workspace\*" &&
                !result.Rules.Single().Enabled, "The template editor did not apply its path and monitor mappings with explicit capture opt-in.");
            DesktopSelfTest.Check(session.SelectedWorkspace == capturedTab, "Previewing workspace layouts changed the active tab.");
        }
        finally
        {
            if (import.IsVisible) import.Close(false);
            await importTask;
        }
        DesktopSelfTest.Pass("Snapshot library previews both layouts in-place, confirms a single tab, and the template editor maps a local path and display.");
    }

    private static void Click(Window window, string key) => window.GetVisualDescendants().OfType<Button>()
        .Single(button => AutomationProperties.GetName(button) == L10n.Get(key)).RaiseEvent(new RoutedEventArgs(Button.ClickEvent));
}
