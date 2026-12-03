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

    internal sealed record Item(string Path, AgentSignal Signal);

    internal static bool TryEnqueue(string profile, AgentSignal signal, DateTime now)
    {
        var metadata = new AgentSignal
        {
            Provider = signal.Provider,
            SessionKey = signal.SessionKey,
            Status = signal.Status,
            Directory = signal.Directory is { Length: > 0 and <= 2048 } folder && !folder.Any(char.IsControl) ? folder : null,
            EventUtcTicks = signal.EventUtcTicks > 0 ? signal.EventUtcTicks : now.Ticks
        };
        if (signal.TestId is not null || !Valid(metadata, now)) return false;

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
                Trim(directory, now);
                Store.Write(Path.Combine(directory, Guid.NewGuid().ToString("N") + ".json"), metadata);
                return true;
            }
            finally { gate.ReleaseMutex(); }
        }
        catch (Exception exception) when (IsFileError(exception)) { return false; }
    }

    internal static Item[] Read(string profile, DateTime now)
    {
        var directory = Path.Combine(profile, DirectoryName);
        try
        {
            if (!Directory.Exists(directory) || !PlainDirectory(profile) || !PlainDirectory(directory)) return [];
            List<Item> result = [];
            foreach (var path in EntryFiles(directory))
            {
                try
                {
                    if (!PlainFile(path)) continue;
                    var file = new FileInfo(path);
                    if (file.Length <= MaximumBytes && Store.Read<AgentSignal>(path) is { } signal && Valid(signal, now))
                        result.Add(new(path, signal));
                    else Delete(path);
                }
                catch (SerializationException) { Delete(path); }
                catch (Exception exception) when (IsFileError(exception)) { }
            }
            return result.OrderBy(item => item.Signal.EventUtcTicks).ToArray();
        }
        catch (Exception exception) when (IsFileError(exception)) { return []; }
    }

    internal static void Acknowledge(IEnumerable<Item> items)
    {
        foreach (var item in items) Delete(item.Path);
    }

    private static void Trim(string directory, DateTime now)
    {
        List<FileInfo> retained = [];
        foreach (var path in EntryFiles(directory))
        {
            try
            {
                if (!PlainFile(path)) continue;
                var file = new FileInfo(path);
                if (file.Length > MaximumBytes || file.LastWriteTimeUtc < now - Retention) Delete(path);
                else retained.Add(file);
            }
            catch (Exception exception) when (IsFileError(exception)) { }
        }
        foreach (var file in retained.OrderByDescending(file => file.LastWriteTimeUtc).Skip(MaximumEntries - 1))
            Delete(file.FullName);
    }

    private static IEnumerable<string> EntryFiles(string directory) => Directory.EnumerateFiles(directory, "*.json")
        .Where(path => Guid.TryParseExact(Path.GetFileNameWithoutExtension(path), "N", out _));

    private static bool Valid(AgentSignal signal, DateTime now) => signal.Status is "waiting" or "done" or "error" &&
        signal.EventUtcTicks > (now - Retention).Ticks && signal.EventUtcTicks <= now.AddMinutes(5).Ticks &&
        signal.Message is null && signal.ConversationId is null && signal.ConversationCreatedUtcTicks == 0 && !signal.SessionViewed && signal.AgentId is null &&
        signal.TestId is null && signal.TestStep is null &&
        signal.Handle == 0 && signal.ConsoleHandle == 0 && signal.ProcessChain is null &&
        (signal.Directory is null || signal.Directory.Length <= 2048 && !signal.Directory.Any(char.IsControl)) &&
        HookProvider.Find(signal.Provider) is { } provider && signal.SessionKey is { } key &&
        key.StartsWith(provider.Id + ":", StringComparison.Ordinal) && key.Length == provider.Id.Length + 65 &&
        key.AsSpan(provider.Id.Length + 1).IndexOfAnyExcept("0123456789ABCDEF") < 0;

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
