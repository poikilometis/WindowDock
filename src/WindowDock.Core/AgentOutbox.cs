using System.Runtime.Serialization;
using System.Security.Cryptography;
using System.Text;

namespace WindowDock;

internal static class AgentOutbox
{
    internal const string DirectoryName = "agent-outbox";
    internal const int MaximumEntries = 250;
    private const int MaximumBytes = 16_384;
    private static readonly TimeSpan Retention = TimeSpan.FromDays(7);

    internal sealed record Item(string Path, AgentSignal Signal, AgentDirectoryHint? Directory = null);

    [DataContract]
    private sealed class Entry
    {
        [DataMember] public string? Provider, SessionKey, Status;
        [DataMember] public long EventUtcTicks;
        [DataMember(EmitDefaultValue = false)] public string? DirectoryKey, DirectoryLabel;
        // Older profiles stored the path here. Consume it once when replaying those entries.
        [DataMember(EmitDefaultValue = false)] public string? Directory { get; set; }
    }

    internal static bool TryEnqueue(string profile, AgentSignal signal, DateTime now)
    {
        if (signal.TestId is not null || !AgentBridge.ValidEventTicks(signal.EventUtcTicks, now)) return false;
        var hint = AgentDirectoryHint.FromPath(signal.Directory);
        var metadata = new Entry
        {
            Provider = signal.Provider,
            SessionKey = signal.SessionKey,
            Status = signal.Status,
            DirectoryKey = hint?.Key,
            DirectoryLabel = hint?.Label,
            EventUtcTicks = signal.EventUtcTicks > 0 ? signal.EventUtcTicks : now.Ticks
        };
        if (!Valid(metadata, now)) return false;

        try
        {
            profile = Path.TrimEndingDirectorySeparator(Path.GetFullPath(profile));
            var identity = OperatingSystem.IsWindows() ? profile.ToUpperInvariant() : profile;
            var scope = OperatingSystem.IsWindows() ? @"Local\" : "";
            using var gate = new Mutex(false, scope + "WindowDock.Outbox." + Convert.ToHexString(SHA256.HashData(Encoding.UTF8.GetBytes(identity)))[..24]);
            try { if (!gate.WaitOne(120)) return false; }
            catch (AbandonedMutexException) { }
            try
            {
                var directory = Path.Combine(profile, DirectoryName);
                if (!PlainDirectory(profile) || !PlainDirectory(directory)) return false;
                Directory.CreateDirectory(directory);
                var name = metadata.SessionKey + ":" + metadata.Status + ":" +
                    metadata.EventUtcTicks.ToString(System.Globalization.CultureInfo.InvariantCulture);
                var path = Path.Combine(directory, Convert.ToHexString(SHA256.HashData(Encoding.UTF8.GetBytes(name)))[..32] + ".json");
                if (File.Exists(path)) return PlainFile(path);
                RetainNewest(directory, now, MaximumEntries - 1);
                Store.Write(path, metadata);
                return true;
            }
            finally { gate.ReleaseMutex(); }
        }
        catch (Exception exception) when (IsFileError(exception)) { return false; }
    }

    internal static Item[] Read(string profile, DateTime now)
    {
        try
        {
            profile = Path.GetFullPath(profile);
            var directory = Path.Combine(profile, DirectoryName);
            if (!Directory.Exists(directory) || !PlainDirectory(profile) || !PlainDirectory(directory)) return [];
            List<Item> result = [];
            foreach (var path in RetainNewest(directory, now, MaximumEntries))
            {
                try
                {
                    if (!PlainFile(path)) continue;
                    if (Store.Read<Entry>(path, MaximumBytes) is { } entry && Valid(entry, now))
                    {
                        var hint = AgentDirectoryHint.FromMetadata(entry.DirectoryKey, entry.DirectoryLabel) ?? AgentDirectoryHint.FromPath(entry.Directory);
                        result.Add(new(path, new AgentSignal
                        {
                            Provider = entry.Provider, SessionKey = entry.SessionKey, Status = entry.Status, EventUtcTicks = entry.EventUtcTicks
                        }, hint));
                    }
                    else Delete(path);
                }
                catch (Exception exception) when (exception is SerializationException or System.Xml.XmlException or InvalidDataException) { Delete(path); }
                catch (Exception exception) when (IsFileError(exception)) { }
            }
            return result.OrderBy(item => item.Signal.EventUtcTicks).ToArray();
        }
        catch (Exception exception) when (IsFileError(exception)) { return []; }
    }

    internal static void Acknowledge(string profile, IEnumerable<Item> items)
    {
        try
        {
            profile = Path.GetFullPath(profile);
            var directory = Path.Combine(profile, DirectoryName);
            if (!PlainDirectory(profile) || !PlainDirectory(directory)) return;
            var comparison = OperatingSystem.IsWindows() ? StringComparison.OrdinalIgnoreCase : StringComparison.Ordinal;
            foreach (var item in items)
            {
                var path = Path.GetFullPath(item.Path);
                if (string.Equals(Path.GetDirectoryName(path), directory, comparison) && IsEntryFile(path)) Delete(path);
            }
        }
        catch (Exception exception) when (IsFileError(exception)) { }
    }

    private static string[] RetainNewest(string directory, DateTime now, int limit)
    {
        var retained = new PriorityQueue<string, long>();
        foreach (var path in Directory.EnumerateFiles(directory, "*.json").Where(IsEntryFile))
        {
            try
            {
                if (!PlainFile(path)) continue;
                var file = new FileInfo(path);
                if (file.Length > MaximumBytes || file.LastWriteTimeUtc < now - Retention) Delete(path);
                else
                {
                    retained.Enqueue(path, file.LastWriteTimeUtc.Ticks);
                    if (retained.Count > limit) Delete(retained.Dequeue());
                }
            }
            catch (Exception exception) when (IsFileError(exception)) { }
        }
        return retained.UnorderedItems.Select(item => item.Element).ToArray();
    }

    private static bool IsEntryFile(string path) => Path.GetExtension(path).Equals(".json", StringComparison.OrdinalIgnoreCase) &&
        Guid.TryParseExact(Path.GetFileNameWithoutExtension(path), "N", out _);

    private static bool Valid(Entry entry, DateTime now) => entry.Status is "waiting" or "done" or "error" &&
        entry.EventUtcTicks > (now - Retention).Ticks && AgentBridge.ValidEventTicks(entry.EventUtcTicks, now) &&
        HookProvider.Find(entry.Provider) is { } provider && AgentBridge.ValidSessionKey(entry.SessionKey, provider.Id);

    private static bool PlainDirectory(string path) => !Directory.Exists(path) ||
        !File.GetAttributes(path).HasFlag(FileAttributes.ReparsePoint);

    private static bool PlainFile(string path) => (File.GetAttributes(path) & (FileAttributes.Directory | FileAttributes.ReparsePoint)) == 0;

    private static bool IsFileError(Exception exception) => exception is IOException or UnauthorizedAccessException or
        SerializationException or ArgumentException or NotSupportedException;

    private static void Delete(string path)
    {
        try { if (PlainFile(path)) File.Delete(path); }
        catch (Exception exception) when (IsFileError(exception)) { }
    }
}
