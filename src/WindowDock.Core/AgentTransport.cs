using System.IO.Pipes;
using System.Runtime.Serialization;
using System.Runtime.Serialization.Json;
using System.Security.Cryptography;
using System.Security.Principal;
using System.Text;
using System.Xml;

namespace WindowDock;

internal static class AgentBridge
{
    public const int MaximumBytes = 16384;
    internal const int MaximumHookCharacters = 2 * 1024 * 1024;
    internal const string ProfileVariable = "WINDOWDOCK_DATA_DIR";
    internal const PipeOptions PipeOptionsForUser = PipeOptions.Asynchronous | PipeOptions.CurrentUserOnly;
    internal static string InstanceName { get; } = "WindowDock." + Hash(Path.GetFullPath(AppContext.BaseDirectory).TrimEnd(Path.DirectorySeparatorChar).ToUpperInvariant());
    internal static string PipeName => ProfilePipeName(Store.DirectoryPath);
    internal static string ProfilePipeName(string directory)
    {
        var path = Path.TrimEndingDirectorySeparator(Path.GetFullPath(directory));
        return InstanceName + "." + Hash(OperatingSystem.IsWindows() ? path.ToUpperInvariant() : path);
    }

    private static string Hash(string value) => Convert.ToHexString(SHA256.HashData(Encoding.UTF8.GetBytes(value)))[..24];

    internal static NamedPipeClientStream CreateClient(string name) => new(".", name, PipeDirection.InOut,
        PipeOptionsForUser, TokenImpersonationLevel.Identification);

    public static bool ValidStatus(string? value) => value is "working" or "waiting" or "done" or "error" or "clear" or "probe";

    internal static bool ValidSessionKey(string? key, string provider) =>
        key is not null && key.Length == provider.Length + 65 && key.StartsWith(provider + ":", StringComparison.Ordinal) &&
        key.AsSpan(provider.Length + 1).IndexOfAnyExcept("0123456789ABCDEF") < 0;

    internal static bool ValidEventTicks(long ticks, DateTime now) => ticks == 0 ||
        ticks >= now.AddDays(-7).Ticks && ticks <= now.AddMinutes(2).Ticks;

    internal static bool ValidSignal(AgentSignal signal, DateTime now)
    {
        if (!ValidStatus(signal.Status) || !ValidEventTicks(signal.EventUtcTicks, now) ||
            !Bounded(signal.AgentId, 256) || !Bounded(signal.Directory, 2048) ||
            signal.Message is { Length: > 2000 } || signal.Message?.Contains('\0') == true ||
            signal.ProcessChain is { } chain && (chain.Count > 24 || chain.Any(process => process is null ||
                process.Id <= 0 || process.StartTicks < 0 || process.StartTicks > now.AddMinutes(2).Ticks))) return false;

        if (signal.TestId is not null)
            return signal.Status == "probe" && signal.TestStep is "started" or "callback" or "finished" or "failed" &&
                Guid.TryParseExact(signal.TestId, "N", out var correlation) && correlation != Guid.Empty &&
                HookProvider.Find(signal.Provider) is not null && signal.SessionKey is null && signal.ConversationId is null &&
                signal.ConversationCreatedUtcTicks == 0 && !signal.SessionViewed;

        if (signal.TestStep is not null) return false;
        if (signal.SessionKey is null)
            return signal.Provider is null && signal.ConversationId is null && signal.ConversationCreatedUtcTicks == 0 &&
                !signal.SessionViewed && (signal.Handle != 0 || !string.IsNullOrWhiteSpace(signal.AgentId));

        return signal.Status != "probe" && HookProvider.Find(signal.Provider) is { } provider && ValidSessionKey(signal.SessionKey, provider.Id) &&
            (signal.ConversationId is null || AgentResume.ParseId(provider.Id, signal.ConversationId) is not null) &&
            (signal.ConversationCreatedUtcTicks == 0 || provider.OpenCodePlugin &&
                signal.ConversationCreatedUtcTicks >= DateTime.UnixEpoch.Ticks && signal.ConversationCreatedUtcTicks <= now.AddMinutes(2).Ticks) &&
            (!signal.SessionViewed || provider.OpenCodePlugin && signal.Status == "clear");
    }

    private static bool Bounded(string? value, int maximum) => value is null || value.Length <= maximum && !value.Any(char.IsControl);
    public static byte[] Encode(AgentSignal signal)
    {
        using var stream = new MemoryStream();
        ContractJson<AgentSignal>.Serializer.WriteObject(stream, signal); return stream.ToArray();
    }
    public static AgentSignal? Decode(byte[] bytes)
    {
        if (bytes.Length is < 2 or > MaximumBytes) return null;
        try
        {
            using var reader = JsonReaderWriterFactory.CreateJsonReader(bytes, new XmlDictionaryReaderQuotas
            {
                MaxDepth = 12, MaxArrayLength = 32, MaxStringContentLength = 2048, MaxNameTableCharCount = 2048
            });
            return ContractJson<AgentSignal>.Serializer.ReadObject(reader) as AgentSignal;
        }
        catch (Exception exception) when (exception is SerializationException or XmlException) { return null; }
    }
    public static async Task<int> SendSignalAsync(AgentSignal signal, CancellationToken cancellationToken = default)
    {
        if (!ValidSignal(signal, DateTime.UtcNow)) return 2;
        var bytes = Encode(signal);
        if (bytes.Length > MaximumBytes) return 2;
        using var timeout = CancellationTokenSource.CreateLinkedTokenSource(cancellationToken);
        timeout.CancelAfter(TimeSpan.FromMilliseconds(1800));
        try
        {
            using var pipe = CreateClient(PipeName);
            await pipe.ConnectAsync(timeout.Token);
            await pipe.WriteAsync(BitConverter.GetBytes(bytes.Length), timeout.Token);
            await pipe.WriteAsync(bytes, timeout.Token); await pipe.FlushAsync(timeout.Token);
            byte[] answer = new byte[1]; await pipe.ReadExactlyAsync(answer, timeout.Token);
            return answer[0] == 1 ? 0 : 4;
        }
        catch (OperationCanceledException) { return 3; }
        catch (Exception exception) when (exception is IOException or UnauthorizedAccessException) { return 3; }
    }
    public static int SendSignal(AgentSignal signal) => SendSignalAsync(signal).GetAwaiter().GetResult();
    internal static async Task<int> DeliverHookAsync(AgentSignal signal, CancellationToken cancellationToken = default)
    {
        var result = await SendSignalAsync(signal, cancellationToken);
        if (result == 3 && !cancellationToken.IsCancellationRequested && AgentOutbox.TryEnqueue(Store.DirectoryPath, signal, DateTime.UtcNow))
            return 0;
        return result;
    }
    public static async Task<int> SendAsync(string[] arguments)
    {
        if (arguments.Length < 2 || !ValidStatus(arguments[1])) return 2;
        var signal = new AgentSignal { Status = arguments[1], Message = "", AgentId = Environment.GetEnvironmentVariable("WINDOWDOCK_AGENT_ID") };
        for (var index = 2; index < arguments.Length; index++)
        {
            if (index + 1 >= arguments.Length) return 2;
            var key = arguments[index++]; var value = arguments[index];
            switch (key)
            {
                case "--hwnd": if (!long.TryParse(value, out signal.Handle)) return 2; break;
                case "--agent-id": signal.AgentId = value; break;
                case "--message": signal.Message = value; break;
                default: return 2;
            }
        }
        if (signal.Handle == 0 && string.IsNullOrWhiteSpace(signal.AgentId)) return 2;
        signal.Message = signal.Message[..Math.Min(2000, signal.Message.Length)];
        return await SendSignalAsync(signal);
    }
}

internal sealed class AgentSignalServer : IAsyncDisposable
{
    private readonly CancellationTokenSource cancellation = new();
    private readonly Task worker;
    private readonly string name = AgentBridge.PipeName;
    private long nextErrorLog;

    public AgentSignalServer(Func<AgentSignal, CancellationToken, Task<bool>> receive) =>
        worker = Task.WhenAll(Enumerable.Range(0, 4).Select(_ => RunAsync(receive)));

    private async Task RunAsync(Func<AgentSignal, CancellationToken, Task<bool>> receive)
    {
        while (!cancellation.IsCancellationRequested)
        {
            try
            {
                await using var pipe = new NamedPipeServerStream(name, PipeDirection.InOut, 4, PipeTransmissionMode.Byte, AgentBridge.PipeOptionsForUser);
                await pipe.WaitForConnectionAsync(cancellation.Token);
                using var timeout = CancellationTokenSource.CreateLinkedTokenSource(cancellation.Token);
                timeout.CancelAfter(TimeSpan.FromMilliseconds(1400));
                byte[] header = new byte[4]; await pipe.ReadExactlyAsync(header, timeout.Token);
                var length = BitConverter.ToInt32(header);
                if (length is < 2 or > AgentBridge.MaximumBytes)
                {
                    await pipe.WriteAsync(new byte[] { 0 }, timeout.Token);
                    continue;
                }
                byte[] body = new byte[length]; await pipe.ReadExactlyAsync(body, timeout.Token);
                var signal = AgentBridge.Decode(body);
                var accepted = signal is not null && AgentBridge.ValidSignal(signal, DateTime.UtcNow) &&
                    await receive(signal, timeout.Token).WaitAsync(timeout.Token);
                await pipe.WriteAsync(new byte[] { accepted ? (byte)1 : (byte)0 }, timeout.Token);
            }
            catch (OperationCanceledException) { }
            catch (Exception exception)
            {
                var now = Environment.TickCount64;
                var previous = Interlocked.Read(ref nextErrorLog);
                if (!cancellation.IsCancellationRequested && now >= previous &&
                    Interlocked.CompareExchange(ref nextErrorLog, now + 60_000, previous) == previous)
                    Store.Log("Agent IPC: " + exception.GetType().Name);
                if (!cancellation.IsCancellationRequested) await Task.Delay(150);
            }
        }
    }
    public async ValueTask DisposeAsync()
    {
        cancellation.Cancel(); await worker.ConfigureAwait(false); cancellation.Dispose();
    }
}
