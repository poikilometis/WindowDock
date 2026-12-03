using System.Drawing;
using System.Runtime.InteropServices;

namespace WindowDock;

internal sealed partial class WindowsWindowBackend
{
    private readonly Dictionary<long, bool> enabledBeforeModal = [];
    private IReadOnlyList<NativeHoverArea> hoverAreas = [];
    private readonly Dictionary<nint, Rectangle> hostGeometry = [];
    private bool translating;
    private void RememberHostOrigin(nint owner = 0)
    {
        if (owner == 0) owner = host.Handle;
        if (owner == 0 || Native.IsIconic(owner) || !Native.GetWindowRect(owner, out var rect)) return;
        hostGeometry[owner] = rect.Rectangle;
    }
    private static Rectangle Offset(Rectangle rectangle, int dx, int dy) { rectangle.Offset(dx, dy); return rectangle; }
    private void PublishHoverTargets() => hover?.Update(hoverAreas.Select(a => new HoverTarget((nint)a.Root, (nint)a.Handle, a.Bounds, a.External, a.Owner)).ToArray());
    private void FollowHostTranslation(nint owner = 0)
    {
        // Runs in the native window-position message, including Windows' modal title-bar
        // move loop. No render-frame, timer or background dispatcher round-trip.
        if (owner == 0) owner = host.Handle;
        if (translating || owner == 0 || Native.IsIconic(owner) || !Native.GetWindowRect(owner, out var rect)) return;
        var known = hostGeometry.TryGetValue(owner, out var previousHost);
        hostGeometry[owner] = rect.Rectangle;
        if (!known) return;
        var resizing = previousHost.Size != rect.Rectangle.Size;
        var dx = rect.Left - previousHost.X; var dy = rect.Top - previousHost.Y;
        // Maximize/restore changes origin and size together. Moving the previous-size
        // panes first creates an unnecessary intermediate frame and another cross-process
        // positioning batch. The committed layout applies their final rectangles once.
        if (resizing) return;
        if ((dx == 0 && dy == 0) || placements.Count == 0) return;
        translating = true;
        try
        {
            bool ThisHost(nint target) => (target == 0 ? host.Handle : target) == owner;
            var translated = new WindowPlacement[placements.Count];
            List<WindowPlacement> moves = new(placements.Count);
            for (var index = 0; index < placements.Count; index++)
            {
                var previous = placements[index];
                translated[index] = previous;
                if (!ThisHost(previous.Owner)) continue;
                var current = translated[index] = previous with
                { Bounds = Offset(previous.Bounds, dx, dy), Clip = Offset(previous.Clip, dx, dy), Card = Offset(previous.Card, dx, dy) };
                var record = previous.Record;
                if (!fitted.TryGetValue(record.Handle, out var applied) || applied != previous ||
                    !CanPosition(record) || !Native.IsWindowVisible(record.Hwnd) || Native.IsIconic(record.Hwnd))
                { layoutSettled = false; continue; }
                moves.Add(current);
            }
            placements = translated;
            var failed = PositionWindows(moves, Native.SWP_NOZORDER | Native.SWP_NOACTIVATE | Native.SWP_NOSIZE);
            foreach (var current in moves)
                if (failed?.Contains(current.Record.Handle) != true) fitted[current.Record.Handle] = current;
            if (failed is not null) layoutSettled = false;
            hoverAreas = hoverAreas.Select(a => ThisHost(a.Owner) ? a with { Bounds = Offset(a.Bounds, dx, dy) } : a).ToArray();
            PublishHoverTargets();
        }
        finally { translating = false; }
    }

    private bool CanPosition(WindowRecord record) => !record.Linked && Tracks(record) && IsLiveOwned(record) && !Native.IsHungAppWindow(record.Hwnd);

    private HashSet<long>? PositionWindows(IReadOnlyList<WindowPlacement> moves, uint flags)
    {
        if (moves.Count == 0) return null;
        var batch = moves.Count > 1 ? Native.BeginWindowBatch(moves.Count) : 0;
        foreach (var placement in moves)
        {
            if (batch == 0) break;
            var bounds = placement.Bounds;
            batch = Native.MoveInBatch(batch, placement.Record.Hwnd, 0, bounds.X, bounds.Y, bounds.Width, bounds.Height, flags);
        }
        if (batch != 0 && Native.EndWindowBatch(batch)) return null;
        HashSet<long>? failed = null;
        foreach (var placement in moves)
        {
            var record = placement.Record;
            var bounds = placement.Bounds;
            if (CanPosition(record) && Native.SetWindowPos(record.Hwnd, 0, bounds.X, bounds.Y, bounds.Width, bounds.Height, flags)) continue;
            (failed ??= []).Add(record.Handle);
        }
        return failed;
    }
    public void RaiseOverlay(nint handle, bool clickThrough = false)
    {
        if (handle == 0 || !Native.IsWindow(handle)) return;
        var disabled = 1; Native.DwmSetWindowAttribute(handle, 3, ref disabled, 4);
        if (clickThrough) Native.SetLong(handle, Native.GWL_EXSTYLE, Native.GetLong(handle, Native.GWL_EXSTYLE) | 0x08000020L);
        Native.SetWindowPos(handle, 0, 0, 0, 0, 0, Native.SWP_NOMOVE | Native.SWP_NOSIZE | Native.SWP_NOACTIVATE);
    }
}

internal static partial class Native
{
    internal const uint SWP_NOREDRAW = 0x0008, SWP_NOSENDCHANGING = 0x0400, SWP_DEFERERASE = 0x2000;
    [DllImport("user32.dll", EntryPoint = "BeginDeferWindowPos", SetLastError = true)] internal static extern nint BeginWindowBatch(int count);
    [DllImport("user32.dll", EntryPoint = "DeferWindowPos", SetLastError = true)] internal static extern nint MoveInBatch(nint batch, nint window, nint after, int x, int y, int width, int height, uint flags);
    [DllImport("user32.dll", EntryPoint = "EndDeferWindowPos", SetLastError = true)] internal static extern bool EndWindowBatch(nint batch);
    [DllImport("user32.dll")] internal static extern bool RedrawWindow(nint window, nint rectangle, nint region, uint flags);
    [DllImport("user32.dll", EntryPoint = "EnableWindow")] internal static extern bool SetEnabled(nint window, bool enabled);
}
