using System.IO.Pipes;
using System.Text;
using System.Text.Json;

namespace WindowDock;

internal static class WorkspaceMcp
{
    internal static string PipeName => AgentBridge.PipeName + ".context";
    internal const int MaximumRequestCharacters = 16 * 1024;
    internal const int MaximumResponse = 128 * 1024;
    private const string ProtocolVersion = "2025-11-25";
    private const string ListWorkspaces = "list_workspaces";
    private const string ListAttention = "list_agent_attention";

    internal static async Task<int> RunAsync()
    {
        using var input = new StreamReader(Console.OpenStandardInput(), new UTF8Encoding(false));
        using var output = new StreamWriter(Console.OpenStandardOutput(), new UTF8Encoding(false)) { AutoFlush = true };
        await ServeAsync(input, output, QueryAsync);
        return 0;
    }

    internal static async Task ServeAsync(TextReader input, TextWriter output, Func<byte, Task<string?>> query)
    {
        var buffer = new char[2048];
        var frame = new StringBuilder();
        var oversized = false;
        int count;
        while ((count = await input.ReadAsync(buffer.AsMemory()).ConfigureAwait(false)) > 0)
        {
            var start = 0;
            for (var index = 0; index < count; index++)
            {
                if (buffer[index] != '\n') continue;
                Append(start, index - start);
                await WriteReplyAsync().ConfigureAwait(false);
                frame.Clear();
                oversized = false;
                start = index + 1;
            }
            Append(start, count - start);
        }
        await WriteReplyAsync().ConfigureAwait(false);

        void Append(int start, int count)
        {
            if (oversized) return;
            if (count > MaximumRequestCharacters - frame.Length)
            {
                oversized = true;
                frame.Clear();
            }
            else frame.Append(buffer, start, count);
        }

        async Task WriteReplyAsync()
        {
            if (oversized)
            {
                await output.WriteLineAsync(JsonSerializer.Serialize(Error(null, -32700, "Request exceeds size limit"))).ConfigureAwait(false);
                return;
            }
            var line = frame.ToString();
            if (string.IsNullOrWhiteSpace(line)) return;
            object? reply;
            try
            {
                using var json = JsonDocument.Parse(line, new JsonDocumentOptions { MaxDepth = 16 });
                reply = await HandleAsync(json.RootElement, query).ConfigureAwait(false);
            }
            catch (JsonException) { reply = Error(null, -32700, "Invalid JSON"); }
            if (reply is not null) await output.WriteLineAsync(JsonSerializer.Serialize(reply)).ConfigureAwait(false);
        }
    }

    private static async Task<object?> HandleAsync(JsonElement request, Func<byte, Task<string?>> query)
    {
        if (request.ValueKind != JsonValueKind.Object || Property(request, "jsonrpc") != "2.0" ||
            Property(request, "method") is not { } method)
            return Error(null, -32600, "Invalid request");
        if (!request.TryGetProperty("id", out var id)) return null;
        if (id.ValueKind is not (JsonValueKind.String or JsonValueKind.Number)) return Error(null, -32600, "Invalid ID");
        id = id.Clone();

        request.TryGetProperty("params", out var parameters);
        switch (method)
        {
            case "initialize":
                var version = Property(parameters, "protocolVersion");
                return Success(id, new
                {
                    protocolVersion = version == "2025-06-18" ? version : ProtocolVersion,
                    capabilities = new { tools = new { listChanged = false } },
                    serverInfo = new { name = "windowdock", version = RuntimePaths.ProductVersion }
                });
            case "ping":
                return Success(id, new { });
            case "tools/list":
                return Success(id, new
                {
                    tools = new[]
                    {
                        Tool(ListWorkspaces, "List WindowDock workspaces and panel counts."),
                        Tool(ListAttention, "List agents currently waiting or reporting errors in WindowDock.")
                    }
                });
            case "tools/call":
                var name = Property(parameters, "name");
                if (name != ListWorkspaces && name != ListAttention) return Error(id, -32602, "Unknown tool");
                if (parameters.TryGetProperty("arguments", out var arguments) &&
                    (arguments.ValueKind != JsonValueKind.Object || arguments.EnumerateObject().MoveNext()))
                    return Error(id, -32602, "This tool takes no arguments");
                var data = await query(name == ListWorkspaces ? (byte)1 : (byte)2).ConfigureAwait(false);
                return Success(id, new
                {
                    content = new[] { new { type = "text", text = data ?? L10n.Get("AgentServices.McpUnavailable") } },
                    isError = data is null
                });
            default:
                return Error(id, -32601, "Method not found");
        }
    }

    private static object Tool(string name, string description) => new
    {
        name, description, inputSchema = new { type = "object", properties = new { }, additionalProperties = false },
        annotations = new { readOnlyHint = true, destructiveHint = false, openWorldHint = false }
    };

    private static string? Property(JsonElement root, string key) =>
        root.ValueKind == JsonValueKind.Object && root.TryGetProperty(key, out var value) && value.ValueKind == JsonValueKind.String
            ? value.GetString() : null;

    private static object Error(JsonElement? id, int code, string message) => new { jsonrpc = "2.0", id, error = new { code, message } };
    private static object Success(JsonElement id, object result) => new { jsonrpc = "2.0", id, result };

    internal static async Task<string?> QueryAsync(byte request)
    {
        if (request is not (1 or 2)) return null;
        using var timeout = new CancellationTokenSource(TimeSpan.FromSeconds(2));
        try
        {
            await using var pipe = AgentBridge.CreateClient(PipeName);
            await pipe.ConnectAsync(timeout.Token).ConfigureAwait(false);
            await pipe.WriteAsync(new byte[] { request }, timeout.Token).ConfigureAwait(false);
            var header = new byte[sizeof(int)];
            await pipe.ReadExactlyAsync(header, timeout.Token).ConfigureAwait(false);
            var length = BitConverter.ToInt32(header);
            if (length is <= 0 or > MaximumResponse) return null;
            var body = new byte[length];
            await pipe.ReadExactlyAsync(body, timeout.Token).ConfigureAwait(false);
            return Encoding.UTF8.GetString(body);
        }
        catch (Exception exception) when (exception is IOException or OperationCanceledException or UnauthorizedAccessException) { return null; }
    }
}

internal sealed class WorkspaceMcpPipe : IDisposable
{
    private readonly CancellationTokenSource lifetime = new();
    private readonly Task worker;
    private int disposed;

    internal WorkspaceMcpPipe(Func<byte, CancellationToken, Task<string?>> getContext)
    {
        var name = WorkspaceMcp.PipeName;
        worker = Task.Run(() => ServeAsync(name, getContext, lifetime.Token));
    }

    private static async Task ServeAsync(string name, Func<byte, CancellationToken, Task<string?>> getContext, CancellationToken stop)
    {
        while (!stop.IsCancellationRequested)
        {
            try
            {
                await using var pipe = new NamedPipeServerStream(name, PipeDirection.InOut, 1,
                    PipeTransmissionMode.Byte, AgentBridge.PipeOptionsForUser);
                await pipe.WaitForConnectionAsync(stop).ConfigureAwait(false);
                using var timeout = CancellationTokenSource.CreateLinkedTokenSource(stop);
                timeout.CancelAfter(TimeSpan.FromSeconds(2));
                var input = new byte[1];
                await pipe.ReadExactlyAsync(input, timeout.Token).ConfigureAwait(false);
                var text = input[0] is 1 or 2 ? await getContext(input[0], timeout.Token).WaitAsync(timeout.Token).ConfigureAwait(false) : null;
                var bytes = text is not null && Encoding.UTF8.GetByteCount(text) <= WorkspaceMcp.MaximumResponse
                    ? Encoding.UTF8.GetBytes(text) : [];
                await pipe.WriteAsync(BitConverter.GetBytes(bytes.Length), timeout.Token).ConfigureAwait(false);
                if (bytes.Length > 0) await pipe.WriteAsync(bytes, timeout.Token).ConfigureAwait(false);
            }
            catch (Exception exception) when (exception is IOException or OperationCanceledException or UnauthorizedAccessException or
                InvalidOperationException or JsonException)
            {
                if (!stop.IsCancellationRequested) await Task.Delay(150, CancellationToken.None).ConfigureAwait(false);
            }
        }
    }

    public void Dispose()
    {
        if (Interlocked.Exchange(ref disposed, 1) != 0) return;
        lifetime.Cancel();
        _ = worker.ContinueWith(_ => lifetime.Dispose(), TaskScheduler.Default);
    }
}
