using WindowDock;

namespace WindowDock.Tests;

internal static partial class Program
{
    private static void ProfileResetPersistence()
    {
        var oldProfile = Store.DirectoryPath;
        var profile = Path.Combine(root, "profile-reset");
        Store.DirectoryPath = profile;
        try
        {
            Directory.CreateDirectory(profile);
            var history = Directory.CreateDirectory(Path.Combine(profile, "terminal-history")).FullName;
            var snapshots = Directory.CreateDirectory(Path.Combine(profile, "workspace-snapshots")).FullName;
            var journal = Path.Combine(profile, $"session-{Environment.ProcessId}-{Guid.NewGuid():N}.json");
            var request = Path.Combine(profile, "profile-reset.json");
            var inbox = Path.Combine(profile, "agent-inbox.json");
            var terminalText = Path.Combine(history, $"{Guid.NewGuid():N}.txt");
            var snapshot = Path.Combine(snapshots, $"{Guid.NewGuid():N}.json");
            var userTemplate = Path.Combine(snapshots, "template.json");
            var userHistory = Path.Combine(history, "notes.txt");
            var userFile = Path.Combine(profile, "local-work.txt");
            var log = Path.Combine(profile, "WindowDock.log");
            var failure = Path.Combine(profile, "update-failed.txt");
            var releaseNotes = Path.Combine(profile, "update-notes.json");
            var invalidConfig = Store.ConfigPath + ".invalid-20261104-091000";
            var empty = new HashSet<string>();

            var config = AppConfig.Default();
            config.ThemeId = "beams";
            var live = new SavedPanel { Id = "live", WorkspaceId = config.SelectedWorkspace,
                ProcessName = "terminal", LastSeenUtc = DateTime.UtcNow.Ticks, KeepTerminalHistory = true };
            var absent = new SavedPanel { Id = "absent", WorkspaceId = config.SelectedWorkspace,
                ProcessName = "terminal", LastSeenUtc = DateTime.UtcNow.Ticks };
            Store.Write(Store.ConfigPath, config);
            Store.Write(Store.ConfigPath + ".bak", config);
            Store.Write(GroupPersistence.PathName, new GroupState { Panels = [live, absent] });
            Store.Write(GroupPersistence.PathName + ".bak", new GroupState { Panels = [live, absent] });
            foreach (var path in new[] { journal, inbox, terminalText, snapshot, userTemplate, userHistory, userFile,
                log, failure, releaseNotes, invalidConfig })
                File.WriteAllText(path, "fixture");

            Check(ProfileResetStore.ApplyPending() == ProfileResetOptions.None, "A normal start tried to reset the profile.");
            ProfileResetStore.Queue(ProfileResetOptions.All, empty);
            Check(File.Exists(inbox) && File.Exists(terminalText) && File.Exists(request), "Queue changed the live profile.");
            ProfileResetStore.Cancel();
            Check(!File.Exists(request) && File.Exists(snapshot), "Cancel deleted actual profile data.");

            var selected = ProfileResetOptions.PendingWindows | ProfileResetOptions.TerminalHistory;
            ProfileResetStore.Queue(selected, new HashSet<string> { absent.Id });
            Check(ProfileResetStore.ApplyPending() == selected, "The selected reset did not survive the queued restart.");
            var saved = Store.Read<GroupState>(GroupPersistence.PathName)!.Panels.Single();
            Check(saved.Id == live.Id && !saved.KeepTerminalHistory && !File.Exists(terminalText),
                "Selective reset retained pending windows, lost live identity, or left terminal history enabled.");
            Check(Store.Read<AppConfig>(Store.ConfigPath)!.ThemeId == "beams" && File.Exists(inbox) && File.Exists(snapshot) && File.Exists(log),
                "Selective reset removed unrelated profile data.");
            Check(!File.Exists(GroupPersistence.PathName + ".bak") && !File.Exists(Store.ConfigPath + ".bak"),
                "A pre-reset backup could resurrect removed settings or saved windows.");
            Check(ProfileResetStore.ApplyPending() == ProfileResetOptions.None, "A completed reset was applied twice.");

            var blocked = Path.Combine(snapshots, $"{Guid.NewGuid():N}.json");
            Directory.CreateDirectory(blocked);
            ProfileResetStore.Queue(ProfileResetOptions.Snapshots | ProfileResetOptions.Diagnostics, empty);
            try { ProfileResetStore.ApplyPending(); Check(false, "Cleanup accepted a directory as a managed snapshot file."); }
            catch (IOException) { }
            Check(File.Exists(request) && File.Exists(snapshot) && File.Exists(log),
                "Failed cleanup lost its request or changed files before validating all selected paths.");
            Directory.Delete(blocked);
            Check(ProfileResetStore.ApplyPending() == (ProfileResetOptions.Snapshots | ProfileResetOptions.Diagnostics),
                "A queued reset could not be retried after a filesystem conflict was removed.");
            Check(!File.Exists(snapshot) && !File.Exists(log) && !File.Exists(failure) && !File.Exists(invalidConfig) &&
                File.Exists(releaseNotes) && File.Exists(inbox), "Snapshots and diagnostics cleanup changed unrelated artifacts.");

            // A full reset must still work when the previous configuration cannot be read.
            File.WriteAllText(Store.ConfigPath, "invalid config");
            ProfileResetStore.Queue(ProfileResetOptions.All, empty);
            Check(ProfileResetStore.ApplyPending() == ProfileResetOptions.All &&
                Store.Read<AppConfig>(Store.ConfigPath)!.ThemeId == AppConfig.Default().ThemeId &&
                Store.Read<GroupState>(GroupPersistence.PathName)!.Panels.Count == 0,
                "A full reset could not replace a corrupt profile with defaults.");
            Check(!File.Exists(inbox) && !File.Exists(releaseNotes) && File.Exists(journal) &&
                File.Exists(userTemplate) && File.Exists(userHistory) && File.Exists(userFile),
                "A full reset kept generated data or removed files it does not own.");

            TestProfileResetLink(inbox, userFile, request, empty);
            TestRedirectedProfile(profile, log, request, empty);
            report.Add("PASS queued selective and full reset, retry after a filesystem conflict, and protection for profile files outside the selected reset.");
        }
        finally { Store.DirectoryPath = oldProfile; }
    }

    private static void TestProfileResetLink(string inbox, string userFile, string request, IReadOnlySet<string> empty)
    {
        try { File.CreateSymbolicLink(inbox, userFile); }
        catch (Exception exception) when (OperatingSystem.IsWindows() && exception is IOException or UnauthorizedAccessException) { return; }
        ProfileResetStore.Queue(ProfileResetOptions.AgentData, empty);
        try { ProfileResetStore.ApplyPending(); Check(false, "Profile cleanup accepted a symbolic link as its inbox."); }
        catch (IOException) { }
        Check(File.Exists(request) && File.ReadAllText(userFile) == "fixture",
            "An unsafe reset rewrote the linked target or lost the queued request.");
        ProfileResetStore.Cancel();
        File.Delete(inbox);
    }

    private static void TestRedirectedProfile(string profile, string log, string request, IReadOnlySet<string> empty)
    {
        var redirected = Path.Combine(root, "redirected-profile");
        try { Directory.CreateSymbolicLink(redirected, profile); }
        catch (Exception exception) when (OperatingSystem.IsWindows() && exception is IOException or UnauthorizedAccessException) { return; }
        File.WriteAllText(log, "fixture");
        Store.DirectoryPath = redirected;
        ProfileResetStore.Queue(ProfileResetOptions.Diagnostics, empty);
        Check(File.Exists(request) && ProfileResetStore.ApplyPending() == ProfileResetOptions.Diagnostics && !File.Exists(log),
            "The active profile cannot be reset when it is a directory link.");
        Store.DirectoryPath = profile;
    }
}
