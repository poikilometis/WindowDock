using System.Drawing;

namespace WindowDock;

internal sealed record ExternalTile(RuntimePanel Panel, Rectangle Bounds);

internal sealed partial class WorkspaceSession
{
    internal IReadOnlyList<ExternalTile> PlanExternalLayout(WorkspaceConfig tab, Rectangle workArea, double scale)
    {
        var panels = PanelsIn(tab).Where(panel => panel.Record.Linked).ToArray();
        if (panels.Length == 0 || workArea.Width <= 0 || workArea.Height <= 0) return [];
        var gap = Math.Max(2, (int)Math.Round(6 * scale));
        var width = Math.Max(1, (int)Math.Round(Config.MinWidth * scale));
        var height = Math.Max(1, (int)Math.Round(Config.MinHeight * scale));
        Rectangle[] bounds;
        Size extent;
        if (tab.Layout == "custom")
        {
            var split = CustomLayout.Plan(PrepareCustomLayout(tab), workArea.Size, width, height, gap);
            var byPanel = split.Slots.Where(slot => slot.Key.PanelId is not null).ToDictionary(slot => slot.Key.PanelId!, slot => slot.Value);
            bounds = panels.Select(panel => byPanel[panel.Id]).ToArray();
            extent = split.Extent;
        }
        else
        {
            // Project the whole grid onto the monitor, including layouts that would scroll inside the host.
            var slotCount = Math.Max(tab.LayoutSlotCount, panels[^1].LayoutSlot + 1);
            var grid = FlexibleLayout.Plan(slotCount, workArea.Size, width, height, tab, gap);
            bounds = panels.Select(panel => grid.Tiles[panel.LayoutSlot]).ToArray();
            extent = grid.Extent;
        }
        return panels.Select((panel, index) =>
        {
            var tile = bounds[index];
            var x = workArea.X + (int)((long)tile.X * workArea.Width / extent.Width);
            var y = workArea.Y + (int)((long)tile.Y * workArea.Height / Math.Max(extent.Height, workArea.Height));
            var right = workArea.X + (int)((long)tile.Right * workArea.Width / extent.Width);
            var bottom = workArea.Y + (int)((long)tile.Bottom * workArea.Height / Math.Max(extent.Height, workArea.Height));
            return new ExternalTile(panel, new(x, y, Math.Max(1, right - x), Math.Max(1, bottom - y)));
        }).ToArray();
    }
}
