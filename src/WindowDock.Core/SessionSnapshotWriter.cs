namespace WindowDock;

// One immutable snapshot queue per session. Disk work never touches UI-owned models.
// A synchronous final save and queued writes share a commit gate and sequence, so an
// older worker cannot overwrite a newer Save/Close, even when I/O completes late.
internal sealed class SessionSnapshotWriter(string configPath, string groupsPath)
{
    internal sealed record Snapshot(long Sequence, byte[] Config, byte[] Groups);
    private readonly object queueGate = new(), commitGate = new();
    private Snapshot? pending;
    private bool running;
    private long sequence, committed, attempted;
    private byte[]? lastConfig;
    private DateTime configStamp;
    private Exception? error;

    internal static AppConfig LoadConfig(string path)
    {
        try
        {
            if (Store.Read<AppConfig>(path) is { } config) return config;
        }
        catch (Exception exception) when (ConfigReadError(exception))
        {
            Store.Log("Settings: " + exception.Message);
            if (exception is not UnauthorizedAccessException)
                try
                {
                    var invalid = new FileInfo(path);
                    if (invalid.Exists && invalid.Length <= 32 * 1024 * 1024)
                        File.Copy(path, path + ".invalid-" + DateTime.UtcNow.ToString("yyyyMMdd-HHmmss", System.Globalization.CultureInfo.InvariantCulture));
                }
                catch (Exception copyError) when (copyError is IOException or UnauthorizedAccessException) { }
        }
        try { return Store.Read<AppConfig>(path + ".bak") ?? AppConfig.Default(); }
        catch (Exception exception) when (ConfigReadError(exception))
        {
            Store.Log("Settings backup: " + exception.Message);
            return AppConfig.Default();
        }
    }

    private static bool ConfigReadError(Exception exception) => exception is IOException or InvalidDataException or
        UnauthorizedAccessException or System.Runtime.Serialization.SerializationException or System.Xml.XmlException;
    internal Snapshot Capture(AppConfig config, GroupState groups) => new(Interlocked.Increment(ref sequence), Store.Serialize(config), Store.Serialize(groups));
    internal void Enqueue(Snapshot snapshot)
    {
        lock (queueGate)
        {
            if (pending is null || snapshot.Sequence > pending.Sequence) pending = snapshot;
            if (running) return;
            running = true; _ = Task.Run(Run);
        }
    }
    private void Run()
    {
        while (true)
        {
            Snapshot next;
            lock (queueGate)
            {
                if (pending is null) { running = false; return; }
                next = pending; pending = null;
            }
            try { WriteNow(next); } catch (Exception exception) { Interlocked.Exchange(ref error, exception); }
        }
    }
    internal Exception? TakeError() => Interlocked.Exchange(ref error, null);
    internal void WriteNow(Snapshot snapshot)
    {
        lock (commitGate)
        {
            if (snapshot.Sequence <= committed || snapshot.Sequence < attempted) return;
            attempted = snapshot.Sequence;
            var file = new FileInfo(configPath);
            var known = lastConfig is not null && file.Exists && file.Length == lastConfig.LongLength && file.LastWriteTimeUtc == configStamp;
            if (!known || !snapshot.Config.AsSpan().SequenceEqual(lastConfig))
            {
                var previousValid = known;
                if (!previousValid && file.Exists)
                    try { previousValid = Store.Read<AppConfig>(configPath) is not null; }
                    catch (Exception exception) when (ConfigReadError(exception)) { }
                Store.WriteBytes(configPath, snapshot.Config, previousValid ? configPath + ".bak" : null);
                lastConfig = snapshot.Config;
                configStamp = File.GetLastWriteTimeUtc(configPath);
            }
            GroupPersistence.SaveBytes(groupsPath, snapshot.Groups); committed = snapshot.Sequence;
        }
    }
}
