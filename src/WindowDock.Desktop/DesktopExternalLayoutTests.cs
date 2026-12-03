using System.Drawing;
using System.Runtime.InteropServices;
using System.Runtime.Versioning;
using static WindowDock.DesktopSelfTest;

namespace WindowDock;

[SupportedOSPlatform("windows")]
internal static class DesktopExternalLayoutTests
{
    internal static async Task RunAsync(MainWindow main)
    {
        var candidate = await SubjectAsync(main, "External layout " + Guid.NewGuid().ToString("N"));
        var originalStyle = Native.GetLong(candidate.Handle, Native.GWL_STYLE);
        var originalOwner = Native.GetWindow(candidate.Handle, 4);
        var panel = main.Session.Attach(candidate, link: true);
        try
        {
            var display = main.Screens.ScreenFromWindow(main) ?? main.Screens.Primary!;
            var work = display.WorkingArea;
            var bounds = new Rectangle(work.X + 32, work.Y + 32, Math.Min(work.Width - 64, 640), Math.Min(work.Height - 64, 400));
            var backend = (WindowsWindowBackend)main.Session.Backend;
            var placed = await backend.PlaceExternalAsync(panel.Record, bounds);
            Check(placed == ExternalPlacement.Placed, "A linked native test window did not move to its tile: " + placed);
            Check(Native.GetWindow(candidate.Handle, 4) == originalOwner &&
                Native.GetLong(candidate.Handle, Native.GWL_STYLE) == originalStyle, "Arranging a linked window modified its owner or frame.");
        }
        finally { main.Session.ReleasePanels([panel], checkpoint: false); }

        var folder = Store.DirectoryPath;
        var source = Path.Combine(folder, "original-project.lnk");
        var copy = Path.Combine(folder, "worktree-launch.lnk");
        var worktree = Directory.CreateDirectory(Path.Combine(folder, "Worktree with spaces")).FullName;
        var shell = Activator.CreateInstance(Type.GetTypeFromProgID("WScript.Shell")!)!;
        try
        {
            dynamic shortcut = ((dynamic)shell).CreateShortcut(source);
            shortcut.TargetPath = RuntimePaths.Executable;
            shortcut.Arguments = "--version";
            shortcut.WorkingDirectory = folder;
            shortcut.Save();
            const int linkFlagsOffset = 20;
            const uint runAsUser = 0x2000;
            var original = File.ReadAllBytes(source);
            BitConverter.GetBytes(BitConverter.ToUInt32(original, linkFlagsOffset) | runAsUser).CopyTo(original, linkFlagsOffset);
            File.WriteAllBytes(source, original);
            WindowsWindowBackend.WriteShortcutCopy(source, worktree, copy);
            dynamic launched = ((dynamic)shell).CreateShortcut(copy);
            Check((string)launched.WorkingDirectory == worktree && (string)launched.TargetPath == RuntimePaths.Executable &&
                (string)launched.Arguments == "--version", "The worktree shortcut did not preserve the target and arguments.");
            Check((BitConverter.ToUInt32(File.ReadAllBytes(copy), linkFlagsOffset) & runAsUser) != 0,
                "The worktree shortcut lost its elevation flag.");
            Check(File.ReadAllBytes(source).SequenceEqual(original), "The original shortcut was rewritten.");
        }
        finally { Marshal.ReleaseComObject(shell); }
        Pass("Native linked windows move with their frames and owners intact; project shortcut copies preserve the launcher and apply a selected Git worktree.");
    }
}
