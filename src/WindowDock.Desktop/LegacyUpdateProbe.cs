using System.Globalization;
using System.Runtime.InteropServices;
using System.Runtime.Versioning;

namespace WindowDock;

[SupportedOSPlatform("windows")]
internal static class LegacyUpdateProbe
{
    private const string ReadyProperty = "WindowDock.PortableUpdateReady";

    internal static bool TryReadWindow(string[] args, string? profile, out nint window)
    {
        window = 0;
        return string.IsNullOrWhiteSpace(profile) && args is ["--agent-status", "probe", "--hwnd", var handle] &&
            nint.TryParse(handle, NumberStyles.Integer, CultureInfo.InvariantCulture, out window) && window != 0;
    }

    internal static bool IsReady(nint window, string expectedExecutable)
    {
        if (window == 0 || Native.GetWindowThreadProcessId(window, out var owner) == 0 || owner == 0 ||
            Native.GetAncestor(window, 2) != window || GetProperty(window, ReadyProperty) != (nint)owner) return false;
        if (!string.Equals(WindowsImages.Path(owner), expectedExecutable, StringComparison.OrdinalIgnoreCase)) return false;

        // The HWND may have changed ownership while its executable was being queried.
        return Native.GetWindowThreadProcessId(window, out var currentOwner) != 0 && currentOwner == owner &&
            GetProperty(window, ReadyProperty) == (nint)owner;
    }

    internal static bool MarkReady(nint window) =>
        Native.GetWindowThreadProcessId(window, out var owner) != 0 && owner == Environment.ProcessId &&
        SetProperty(window, ReadyProperty, (nint)owner);

    internal static void ClearReady(nint window) => RemoveProperty(window, ReadyProperty);

    [DllImport("user32.dll", EntryPoint = "GetPropW", CharSet = CharSet.Unicode, ExactSpelling = true)]
    private static extern nint GetProperty(nint window, string name);

    [DllImport("user32.dll", EntryPoint = "SetPropW", CharSet = CharSet.Unicode, ExactSpelling = true)]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static extern bool SetProperty(nint window, string name, nint value);

    [DllImport("user32.dll", EntryPoint = "RemovePropW", CharSet = CharSet.Unicode, ExactSpelling = true)]
    private static extern nint RemoveProperty(nint window, string name);
}
