using System.Runtime.InteropServices;
using System.Drawing;

namespace WindowDock;

internal enum ExternalPlacement { Placed, Gone, Unresponsive, OtherDesktop, FullScreen, WindowsRefused, OutsideTile }

internal sealed partial class WindowsWindowBackend
{
    internal async Task<ExternalPlacement> PlaceExternalAsync(WindowRecord record, Rectangle bounds, CancellationToken cancellation = default)
    {
        var hwnd = record.Hwnd;
        if (!IsLinked()) return ExternalPlacement.Gone;
        if (!VirtualDesktops.OnCurrent(hwnd)) return ExternalPlacement.OtherDesktop;
        if (Native.IsHungAppWindow(hwnd)) return ExternalPlacement.Unresponsive;
        if (WindowsScreens.IsFullScreen(hwnd)) return ExternalPlacement.FullScreen;

        if (Native.IsIconic(hwnd) || Native.IsZoomed(hwnd))
        {
            Native.ShowWindowAsync(hwnd, 4); // SW_SHOWNOACTIVATE
            for (var attempt = 0; attempt < 8 && (Native.IsIconic(hwnd) || Native.IsZoomed(hwnd)); attempt++)
                await Task.Delay(45, cancellation);
            if (Native.IsIconic(hwnd) || Native.IsZoomed(hwnd)) return ExternalPlacement.WindowsRefused;
        }

        for (var pass = 0; pass < 2; pass++)
        {
            cancellation.ThrowIfCancellationRequested();
            if (!IsLinked()) return ExternalPlacement.Gone;
            if (!Native.GetWindowRect(hwnd, out var old)) return ExternalPlacement.Gone;
            var frame = Frame(hwnd, old.Rectangle);
            var target = Rectangle.FromLTRB(bounds.Left + old.Left - frame.Left, bounds.Top + old.Top - frame.Top,
                bounds.Right + old.Right - frame.Right, bounds.Bottom + old.Bottom - frame.Bottom);
            const uint flags = Native.SWP_ASYNCWINDOWPOS | Native.SWP_NOACTIVATE | Native.SWP_SHOWWINDOW | 0x0200; // SWP_NOOWNERZORDER
            if (!Native.SetWindowPos(hwnd, 0, target.X, target.Y, target.Width, target.Height, flags))
                return ExternalPlacement.WindowsRefused;
            await Task.Delay(150, cancellation);
            if (!IsLinked()) return ExternalPlacement.Gone;
            if (Native.GetWindowRect(hwnd, out var actual) && Near(Frame(hwnd, actual.Rectangle), bounds))
                return ExternalPlacement.Placed;
        }
        return ExternalPlacement.OutsideTile;

        bool IsLinked() => record.Linked && attached.TryGetValue(record.Handle, out var tracked) &&
            ReferenceEquals(record, tracked) && IsAlive(record);
    }

    [DllImport("dwmapi.dll", EntryPoint = "DwmGetWindowAttribute")]
    private static extern int GetWindowFrame(nint handle, int attribute, out Native.Rect rect, int size);

    private static Rectangle Frame(nint handle, Rectangle fallback)
    {
        var current = GetWindowFrame(handle, 9, out var rect, Marshal.SizeOf<Native.Rect>()) == 0 ? rect.Rectangle : fallback;
        return current.IsEmpty ? fallback : current;
    }

    private static bool Near(Rectangle first, Rectangle second) =>
        Math.Abs(first.Left - second.Left) <= 5 && Math.Abs(first.Right - second.Right) <= 5 &&
        Math.Abs(first.Top - second.Top) <= 5 && Math.Abs(first.Bottom - second.Bottom) <= 5;
}
