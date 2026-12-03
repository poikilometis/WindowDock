using Avalonia.Controls;
using Avalonia.Platform;

namespace WindowDock;

internal sealed partial class MainWindow
{
    private bool arrangingExternal;

    private MenuItem ExternalLayoutMenu(WorkspaceConfig workspace)
    {
        var menu = Group(L10n.Get("ExternalLayout.Arrange"), Screens.All.Select((display, index) =>
            AsyncItem(string.IsNullOrWhiteSpace(display.DisplayName) ? L10n.Format("Workflow.DisplayNumber", index + 1) : display.DisplayName,
                () => ArrangeExternalAsync(workspace, display))));
        menu.IsEnabled = OperatingSystem.IsWindows() && !arrangingExternal && Session.PanelsIn(workspace).Any(panel => panel.Record.Linked);
        return menu;
    }

    private async Task ArrangeExternalAsync(WorkspaceConfig workspace, Screen display)
    {
        if (!OperatingSystem.IsWindows() || arrangingExternal || Session.Backend is not WindowsWindowBackend backend) return;
        var displayId = ScreenKey(display);
        if (Screens.All.FirstOrDefault(screen => ScreenKey(screen) == displayId) is not { } target)
        {
            SetStatus(L10n.Get("ExternalLayout.DisplayUnavailable"));
            return;
        }
        var area = target.WorkingArea;
        var tiles = Session.PlanExternalLayout(workspace, new(area.X, area.Y, area.Width, area.Height), target.Scaling);
        if (tiles.Count == 0) return;
        arrangingExternal = true;
        try
        {
            var results = await Task.WhenAll(tiles.Select(PlaceAsync));
            var placed = results.Count(result => result.Outcome == ExternalPlacement.Placed);
            var summary = L10n.Format("ExternalLayout.Summary", placed, tiles.Count);
            SetStatus(summary);
            if (placed < tiles.Count && !closing) await ShowEditorAsync(new ExternalLayoutReport(summary, results));
        }
        catch (OperationCanceledException) when (closing) { }
        finally { arrangingExternal = false; }

        async Task<ExternalLayoutResult> PlaceAsync(ExternalTile tile)
        {
            if (!OperatingSystem.IsWindows()) throw new PlatformNotSupportedException();
            var outcome = await backend.PlaceExternalAsync(tile.Panel.Record, tile.Bounds, recoveryLifetime.Token);
            return new(tile.Panel.Caption, outcome);
        }
    }
}

internal sealed record ExternalLayoutResult(string Name, ExternalPlacement Outcome);

internal sealed class ExternalLayoutReport : EditorWindow
{
    internal ExternalLayoutReport(string summary, IReadOnlyList<ExternalLayoutResult> results)
        : base(L10n.Get("ExternalLayout.Arrange"), 620, 420, L10n.Get("BasicDialogs.Close"))
    {
        Note(summary);
        Body.Children.Add(new ListBox { Height = 225, ItemsSource = results, ItemTemplate = Rows.Template<ExternalLayoutResult>(
            result => Rows.Line(result.Name, L10n.Get("ExternalLayout." + result.Outcome))) });
    }
}
