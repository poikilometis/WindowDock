using System.Runtime.InteropServices;
using System.Runtime.InteropServices.ComTypes;

namespace WindowDock;

internal sealed partial class WindowsWindowBackend
{
    public ShortcutProcess OpenProjectShortcut(string path, string directory)
    {
        if (string.IsNullOrWhiteSpace(directory)) return WindowsTerminalLayout.OpenShortcut(path);
        if (!RecoveryShortcut.IsShortcutPath(path) || !File.Exists(path))
            throw new FileNotFoundException(L10n.Get("Recovery.ShortcutUnavailable"));

        // The working folder lives in the shortcut. Rewrite a launch copy so the
        // original still has its own Start in folder and Windows launch properties.
        var copy = Path.Combine(Path.GetTempPath(), $"WindowDock-{Guid.NewGuid():N}.lnk");
        try
        {
            WriteShortcutCopy(path, directory, copy);
            return WindowsTerminalLayout.OpenShortcut(copy);
        }
        finally
        {
            try { File.Delete(copy); }
            catch (Exception exception) when (exception is IOException or UnauthorizedAccessException) { Store.Log(exception.Message); }
        }
    }

    internal static void WriteShortcutCopy(string path, string directory, string destination)
    {
        var link = Activator.CreateInstance(Type.GetTypeFromCLSID(new("00021401-0000-0000-C000-000000000046"))!)!;
        try
        {
            var file = (IPersistFile)link;
            file.Load(path, 0); // STGM_READ
            ((IShellLinkDirectory)link).SetWorkingDirectory(directory);
            file.Save(destination, false);
        }
        finally { Marshal.ReleaseComObject(link); }
    }

    [ComImport, Guid("000214F9-0000-0000-C000-000000000046"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
    private interface IShellLinkDirectory
    {
        // These preceding IShellLinkW slots are unused.
        void GetPath();
        void GetIDList();
        void SetIDList();
        void GetDescription();
        void SetDescription();
        void GetWorkingDirectory();
        void SetWorkingDirectory([MarshalAs(UnmanagedType.LPWStr)] string directory);
    }
}
