using System.Globalization;
using System.Runtime.Serialization;

namespace WindowDock;

// Called before the next session opens the profile. A failed reset keeps its request
// so the same choices can be applied again without an autosave reviving old data.
internal static class ProfileResetStore
{
    private const string RequestFile = "profile-reset.json";
    private const string ConfigFile = "settings.json";
    private const string GroupsFile = "groups.json";
    private const long MaximumRequestBytes = 16 * 1024 * 1024;
    private const ProfileResetOptions ConfigOptions = ProfileResetOptions.Layout | ProfileResetOptions.Startup |
        ProfileResetOptions.PendingWindows | ProfileResetOptions.SavedWindows | ProfileResetOptions.Projects |
        ProfileResetOptions.Rules | ProfileResetOptions.Appearance | ProfileResetOptions.Preferences | ProfileResetOptions.AgentData;
    private const ProfileResetOptions GroupOptions = ProfileResetOptions.Layout | ProfileResetOptions.PendingWindows |
        ProfileResetOptions.SavedWindows | ProfileResetOptions.Projects | ProfileResetOptions.Appearance |
        ProfileResetOptions.AgentData | ProfileResetOptions.TerminalHistory;
    private static readonly StringComparison FileNameComparison =
        OperatingSystem.IsWindows() ? StringComparison.OrdinalIgnoreCase : StringComparison.Ordinal;

    [DataContract]
    private sealed class Request(ProfileResetOptions options, string[] pendingIds)
    {
        [DataMember] public int Version { get; set; } = 1;
        [DataMember] public ProfileResetOptions Options { get; set; } = options;
        [DataMember] public string[] PendingIds { get; set; } = pendingIds;
    }

    internal static void Queue(ProfileResetOptions options, IReadOnlySet<string> pendingIds)
    {
        if (!Valid(options)) throw new ArgumentOutOfRangeException(nameof(options));
        var profile = ActiveProfilePath();
        var requestPath = Path.Combine(profile, RequestFile);
        RequirePlain(requestPath);
        var ids = options.HasFlag(ProfileResetOptions.PendingWindows) && !options.HasFlag(ProfileResetOptions.SavedWindows)
            ? pendingIds.Where(id => !string.IsNullOrEmpty(id)).ToArray()
            : [];
        var request = Store.Serialize(new Request(options, ids));
        if (request.Length > MaximumRequestBytes) throw new InvalidDataException("Profile reset request exceeds the supported size.");
        Store.WriteBytes(requestPath, request);
    }

    internal static void Cancel()
    {
        if (Attributes(Path.Combine(Store.DirectoryPath, RequestFile)) is null) return;
        var requestPath = Path.Combine(ActiveProfilePath(), RequestFile);
        RequirePlain(requestPath);
        File.Delete(requestPath);
    }

    internal static ProfileResetOptions ApplyPending()
    {
        if (Attributes(Path.Combine(Store.DirectoryPath, RequestFile)) is null) return ProfileResetOptions.None;
        var profile = ActiveProfilePath();
        var requestPath = Path.Combine(profile, RequestFile);
        RequirePlain(requestPath);
        if (new FileInfo(requestPath).Length > MaximumRequestBytes ||
            Store.Read<Request>(requestPath) is not { Version: 1, PendingIds: not null } request ||
            !Valid(request.Options))
            throw new InvalidDataException("Invalid WindowDock profile reset request.");

        var options = request.Options;
        var configPath = Path.Combine(profile, ConfigFile);
        var groupsPath = Path.Combine(profile, GroupsFile);
        var resetConfig = (options & ConfigOptions) != 0;
        var resetGroups = (options & GroupOptions) != 0;
        var deletions = Deletions(profile, options, resetConfig, resetGroups).Distinct().ToArray();
        foreach (var path in deletions) RequirePlain(path);
        if (resetConfig) RequirePlain(configPath);
        if (resetGroups) RequirePlain(groupsPath);

        if (resetConfig || resetGroups)
        {
            var all = options == ProfileResetOptions.All;
            var config = !all && resetConfig ? ReadWithBackup<AppConfig>(configPath) ?? AppConfig.Default() : AppConfig.Default();
            var groups = !all && resetGroups ? ReadWithBackup<GroupState>(groupsPath) ?? new() : new();
            var (cleanConfig, cleanGroups) = ProfileResetState.Reset(config, groups, options, request.PendingIds.ToHashSet(StringComparer.Ordinal));
            // Write fresh state without adding any pre-reset data as a backup.
            if (resetConfig) Store.Write(configPath, cleanConfig);
            if (resetGroups) Store.Write(groupsPath, cleanGroups);
        }

        foreach (var path in deletions) File.Delete(path);
        File.Delete(requestPath);
        return options;
    }

    private static T? ReadWithBackup<T>(string path) where T : class
    {
        try { return Store.Read<T>(path) ?? Store.Read<T>(path + ".bak"); }
        catch (Exception exception) when ((exception is SerializationException or InvalidDataException or System.Xml.XmlException) && File.Exists(path + ".bak"))
        {
            return Store.Read<T>(path + ".bak") ?? throw new InvalidDataException("The profile backup is empty.");
        }
    }

    private static IEnumerable<string> Deletions(string profile, ProfileResetOptions options, bool resetConfig, bool resetGroups)
    {
        foreach (var path in Directory.EnumerateFileSystemEntries(profile))
        {
            var name = Path.GetFileName(path);
            if (IsManagedSibling(name, RequestFile, main: false) ||
                ((resetConfig || options.HasFlag(ProfileResetOptions.Diagnostics)) && IsInvalidCopy(name, ConfigFile)) ||
                ((resetGroups || options.HasFlag(ProfileResetOptions.Diagnostics)) && IsInvalidCopy(name, GroupsFile)) ||
                (resetConfig && IsManagedSibling(name, ConfigFile, main: false)) ||
                (resetGroups && IsManagedSibling(name, GroupsFile, main: false)) ||
                (options.HasFlag(ProfileResetOptions.AgentData) && IsManagedSibling(name, "agent-inbox.json", main: true)) ||
                (options.HasFlag(ProfileResetOptions.Diagnostics) &&
                    (name.Equals("WindowDock.log", FileNameComparison) || name.Equals(Store.PreviousLog, FileNameComparison) ||
                     name.Equals("update-failed.txt", FileNameComparison))) ||
                (options == ProfileResetOptions.All && IsManagedSibling(name, "update-notes.json", main: true)))
                yield return path;
        }
        if (options.HasFlag(ProfileResetOptions.TerminalHistory))
            foreach (var path in NumberedFiles(profile, "terminal-history", ".txt")) yield return path;
        if (options.HasFlag(ProfileResetOptions.AgentData))
            foreach (var path in NumberedFiles(profile, AgentOutbox.DirectoryName, ".json")) yield return path;
        if (options.HasFlag(ProfileResetOptions.Snapshots))
            foreach (var path in NumberedFiles(profile, "workspace-snapshots", ".json")) yield return path;
    }

    private static IEnumerable<string> NumberedFiles(string profile, string directoryName, string extension)
    {
        var directory = Path.Combine(profile, directoryName);
        if (Attributes(directory) is null) yield break;
        RequirePlain(directory, directory: true);
        foreach (var path in Directory.EnumerateFileSystemEntries(directory))
        {
            var name = Path.GetFileName(path);
            if (name.Length >= 32 + extension.Length && Guid.TryParseExact(name.AsSpan(0, 32), "N", out _) &&
                IsManagedSibling(name, name[..32] + extension, main: true))
                yield return path;
        }
    }

    private static bool IsManagedSibling(string name, string file, bool main)
    {
        if (main && name.Equals(file, FileNameComparison)) return true;
        if (name.Equals(file + ".bak", FileNameComparison)) return true;
        var prefix = file + ".tmp-";
        return name.StartsWith(prefix, FileNameComparison) && Guid.TryParseExact(name.AsSpan(prefix.Length), "N", out _);
    }

    private static bool IsInvalidCopy(string name, string file)
    {
        var prefix = file + ".invalid-";
        return name.StartsWith(prefix, FileNameComparison) &&
            DateTime.TryParseExact(name.AsSpan(prefix.Length), "yyyyMMdd-HHmmss", CultureInfo.InvariantCulture, DateTimeStyles.None, out _);
    }

    private static bool Valid(ProfileResetOptions options) =>
        options != ProfileResetOptions.None && (options & ~ProfileResetOptions.All) == 0;

    private static FileAttributes? Attributes(string path)
    {
        try { return File.GetAttributes(path); }
        catch (FileNotFoundException) { return null; }
        catch (DirectoryNotFoundException) { return null; }
    }

    private static void RequirePlain(string path, bool directory = false)
    {
        if (Attributes(path) is not { } attributes) return;
        if ((attributes & FileAttributes.ReparsePoint) != 0 || attributes.HasFlag(FileAttributes.Directory) != directory)
            throw new IOException("The profile reset path is not a regular " + (directory ? "directory: " : "file: ") + path);
    }

    private static string ActiveProfilePath()
    {
        var profile = Path.GetFullPath(Store.DirectoryPath);
        if (Attributes(profile) is not { } attributes) return profile;
        if (!attributes.HasFlag(FileAttributes.Directory)) throw new IOException("The active profile is not a directory: " + profile);
        // A package manager or the user may redirect the active profile itself.
        // Artifact and subdirectory checks still reject links below this boundary.
        return (attributes & FileAttributes.ReparsePoint) != 0 &&
            new DirectoryInfo(profile).ResolveLinkTarget(returnFinalTarget: true) is DirectoryInfo resolved
            ? resolved.FullName : profile;
    }
}
