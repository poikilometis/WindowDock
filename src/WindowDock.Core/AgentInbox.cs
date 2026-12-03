using System.Runtime.Serialization;
using System.Security.Cryptography;
using System.Text;

namespace WindowDock;

internal sealed record AgentDirectoryHint(string Key, string? Label)
{
    internal static AgentDirectoryHint? FromPath(string? value)
    {
        if (string.IsNullOrWhiteSpace(value) || value.Length > 2048 || value.Any(char.IsControl)) return null;
        try
        {
            var path = Environment.ExpandEnvironmentVariables(value);
            if (!Path.IsPathFullyQualified(path)) return null;
            path = Path.TrimEndingDirectorySeparator(Path.GetFullPath(path));
            var canonical = path.Replace('\\', '/');
            if (OperatingSystem.IsWindows()) canonical = canonical.ToUpperInvariant();
            return new("directory:" + Convert.ToHexString(SHA256.HashData(Encoding.UTF8.GetBytes(canonical))),
                AgentInbox.ShortLabel(Path.GetFileName(path)));
        }
        catch (Exception exception) when (exception is ArgumentException or IOException or NotSupportedException) { return null; }
    }

    internal static AgentDirectoryHint? FromMetadata(string? key, string? label) =>
        key is { Length: 74 } && key.StartsWith("directory:", StringComparison.Ordinal) &&
        key.AsSpan(10).IndexOfAnyExcept("0123456789ABCDEF") < 0 ? new(key, AgentInbox.ShortLabel(label)) : null;
}

[DataContract]
internal sealed record AgentInboxEntry(
    [property: DataMember] string Id,
    [property: DataMember] string Key,
    [property: DataMember] string? PanelId,
    [property: DataMember] string? PanelLabel,
    [property: DataMember] string? Provider,
    [property: DataMember] string? ProjectKey,
    [property: DataMember] string? ProjectLabel,
    [property: DataMember] string Status,
    [property: DataMember] DateTime ReceivedUtc,
    [property: DataMember(EmitDefaultValue = false)] long SourceTicks,
    [property: DataMember(EmitDefaultValue = false)] bool Read = false,
    [property: DataMember(EmitDefaultValue = false)] DateTime SnoozedUntilUtc = default)
{
    internal bool IsSnoozed(DateTime now) => SnoozedUntilUtc > now;
    internal bool IsUnread(DateTime now) => !Read && !IsSnoozed(now);
    internal bool NeedsAttention => Status is "waiting" or "error";
}

internal sealed class AgentInbox : IDisposable
{
    internal const int MaximumEntries = 250;
    private static readonly TimeSpan Retention = TimeSpan.FromDays(30);
    private readonly string path;
    private readonly Timer saveTimer;
    private readonly object writeGate = new();
    private AgentInboxEntry[] entries;
    private AgentInboxEntry[]? written;
    private int flushScheduled;

    internal AgentInbox(string directory)
    {
        path = Path.Combine(directory, "agent-inbox.json");
        entries = Load(out var needsTrim);
        written = needsTrim ? null : entries;
        saveTimer = new(_ =>
        {
            Interlocked.Exchange(ref flushScheduled, 0);
            Flush();
        });
        if (needsTrim) QueueSave();
    }

    internal IEnumerable<AgentInboxEntry> Recent(DateTime now) => entries.Where(entry => entry.ReceivedUtc > now - Retention);

    internal DateTime NextRefresh(DateTime now)
    {
        var recent = Recent(now).ToArray();
        if (recent.Length != entries.Length) Update(recent);
        var refresh = DateTime.MaxValue;
        foreach (var entry in recent)
        {
            var expires = entry.ReceivedUtc + Retention;
            if (expires < refresh) refresh = expires;
            if (entry.IsSnoozed(now) && entry.SnoozedUntilUtc < refresh) refresh = entry.SnoozedUntilUtc;
        }
        return refresh;
    }

    internal string? Record(string key, AgentSignal signal, RuntimePanel? panel, ProjectProfile? project, DateTime now,
        AgentDirectoryHint? directoryHint = null, bool replay = false)
    {
        if (key.Length is 0 or > 256 || signal.Status is not ("waiting" or "error" or "done")) return null;
        var recent = Recent(now).ToArray();
        if (signal.EventUtcTicks > 0 && recent.Any(entry => entry.Key == key && (entry.SourceTicks == signal.EventUtcTicks ||
            !replay && entry.SourceTicks > signal.EventUtcTicks)))
            return null;

        var directory = directoryHint ?? AgentDirectoryHint.FromPath(string.IsNullOrWhiteSpace(signal.Directory)
            ? panel?.Record.ProjectDirectory : signal.Directory);
        var group = project?.Id ?? directory?.Key;
        var label = project?.Name ?? directory?.Label;

        var entry = new AgentInboxEntry(Guid.NewGuid().ToString("N"), key, panel?.Id, ShortLabel(panel?.Alias),
            HookProvider.Find(signal.Provider)?.Id, group, ShortLabel(label), signal.Status, now, signal.EventUtcTicks);
        Update(replay ? recent.Append(entry).OrderByDescending(item => item.ReceivedUtc).Take(MaximumEntries).ToArray() :
            [entry, .. recent.Take(MaximumEntries - 1)]);
        return entry.Id;
    }

    internal bool MarkRead(string id, bool read, DateTime now) => Modify(id, now,
        entry => entry with { Read = read, SnoozedUntilUtc = default });

    internal bool ToggleSnooze(string id, DateTime now) => Modify(id, now, entry =>
        entry with { Read = false, SnoozedUntilUtc = entry.IsSnoozed(now) ? default : now.AddMinutes(15) });

    private bool Modify(string id, DateTime now, Func<AgentInboxEntry, AgentInboxEntry> edit)
    {
        var recent = Recent(now).ToArray();
        var index = Array.FindIndex(recent, entry => entry.Id == id);
        if (index < 0) return false;
        var updated = edit(recent[index]);
        if (updated == recent[index]) return false;
        recent[index] = updated;
        Update(recent);
        return true;
    }

    private void Update(AgentInboxEntry[] snapshot)
    {
        Volatile.Write(ref entries, snapshot);
        QueueSave();
    }

    private void QueueSave()
    {
        if (Interlocked.Exchange(ref flushScheduled, 1) == 0) saveTimer.Change(500, Timeout.Infinite);
    }

    private AgentInboxEntry[] Load(out bool needsTrim)
    {
        needsTrim = false;
        try
        {
            if (!IsPlainInbox()) return [];
            var now = DateTime.UtcNow;
            var stored = Store.Read<AgentInboxEntry[]>(path, 1024 * 1024) ?? [];
            var retained = stored
                .Where(entry => entry is not null && Guid.TryParseExact(entry.Id, "N", out _) && entry.Key is { Length: > 0 and <= 256 } &&
                    entry.Status is "waiting" or "error" or "done" && entry.ReceivedUtc > now - Retention && entry.ReceivedUtc <= now.AddDays(1))
                .DistinctBy(entry => entry.Id).OrderByDescending(entry => entry.ReceivedUtc).Take(MaximumEntries)
                .Select(entry => entry with { PanelLabel = ShortLabel(entry.PanelLabel), ProjectLabel = ShortLabel(entry.ProjectLabel) }).ToArray();
            needsTrim = retained.Length != stored.Length;
            return retained;
        }
        catch (Exception exception) when (IsFileError(exception))
        {
            Store.Log("Agent inbox: " + exception.GetType().Name);
            return [];
        }
    }

    internal static string? ShortLabel(string? value)
    {
        if (string.IsNullOrWhiteSpace(value) || value.Any(char.IsControl)) return null;
        var label = value.Trim();
        return label.Length <= 128 ? label : label[..(char.IsHighSurrogate(label[127]) ? 127 : 128)];
    }

    internal bool Flush()
    {
        lock (writeGate)
        {
            var snapshot = Volatile.Read(ref entries);
            if (ReferenceEquals(snapshot, written)) return true;
            try
            {
                if (!IsPlainInbox()) return false;
                Store.Write(path, snapshot);
                written = snapshot;
                return true;
            }
            catch (Exception exception) when (IsFileError(exception))
            {
                Store.Log("Agent inbox: " + exception.GetType().Name);
                return false;
            }
        }
    }

    private bool IsPlainInbox()
    {
        try { return (File.GetAttributes(path) & (FileAttributes.Directory | FileAttributes.ReparsePoint)) == 0; }
        catch (FileNotFoundException) { return true; }
        catch (DirectoryNotFoundException) { return true; }
    }

    private static bool IsFileError(Exception exception) => exception is IOException or UnauthorizedAccessException or
        SerializationException or System.Xml.XmlException;

    public void Dispose()
    {
        saveTimer.Dispose();
        Flush();
    }
}

internal sealed partial class WorkspaceSession
{
    private readonly AgentInbox inbox = new(Store.DirectoryPath);

    internal IEnumerable<AgentInboxEntry> InboxEntries(DateTime now) => inbox.Recent(now);
    internal DateTime NextInboxRefresh(DateTime now) => inbox.NextRefresh(now);

    internal Task<bool> ReplayAgentOutboxAsync(IEnumerable<AgentOutbox.Item> items)
    {
        var changed = false;
        foreach (var item in items)
        {
            var signal = item.Signal;
            if (!AgentBridge.ValidEventTicks(signal.EventUtcTicks, DateTime.UtcNow) || signal.EventUtcTicks == 0 ||
                string.IsNullOrEmpty(signal.SessionKey)) continue;
            var directory = item.Directory ?? AgentDirectoryHint.FromPath(signal.Directory);
            var matches = Panels.Where(panel => panel.HookSessions.Contains(signal.SessionKey) && CanOpenConversation(panel, signal.SessionKey)).Take(2).ToArray();
            var panel = matches.Length == 1 ? matches[0] : null;
            var project = panel is null ? UnambiguousTaskProject(directory)
                : Config.Projects.FirstOrDefault(candidate => candidate.Id == panel.ProjectId);
            changed |= inbox.Record(signal.SessionKey, signal, panel, project, new DateTime(signal.EventUtcTicks, DateTimeKind.Utc),
                directory, replay: true) is not null;
        }
        if (changed) AgentActivityChanged?.Invoke();
        return Task.Run(inbox.Flush);
    }

    internal void MarkInboxRead(string id, bool read = true)
    {
        if (inbox.MarkRead(id, read, DateTime.UtcNow)) AgentActivityChanged?.Invoke();
    }

    internal void ToggleInboxSnooze(string id)
    {
        if (inbox.ToggleSnooze(id, DateTime.UtcNow)) AgentActivityChanged?.Invoke();
    }

    internal RuntimePanel? InboxPanel(AgentInboxEntry entry)
    {
        if (entry.Key.StartsWith("panel:", StringComparison.Ordinal))
            return Panels.FirstOrDefault(panel => panel.Id == entry.PanelId);

        var matches = Panels.Where(panel => panel.HookSessions.Contains(entry.Key)).Take(2).ToArray();
        return matches.Length == 1 && CanOpenConversation(matches[0], entry.Key) ? matches[0] : null;
    }

    internal void BindInboxPanel(AgentInboxEntry entry, RuntimePanel panel)
    {
        if (!Panels.Contains(panel) || entry.Key.StartsWith("panel:", StringComparison.Ordinal)) return;
        if (HookSessions.ContainsKey(entry.Key)) BindHook(entry.Key, panel);
        else
        {
            UnlinkOtherHookBindings(entry.Key, panel);
            panel.RememberHookKey(entry.Key);
            RequestSave();
            AgentActivityChanged?.Invoke();
        }
    }
}
