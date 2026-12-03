using System.Text.Json;
using static WindowDock.DesktopSelfTest;

namespace WindowDock;

internal static class DesktopMcpTests
{
    internal static async Task RunAsync()
    {
        using var input = new StringReader("""
            {"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25"}}
            {"jsonrpc":"2.0","method":"notifications/initialized"}
            {"jsonrpc":"2.0","id":2,"method":"tools/list"}
            {"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"list_agent_attention","arguments":{}}}
            {"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"list_workspaces","arguments":{}}}
            {"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"execute_shell"}}
            """);
        using var output = new StringWriter();
        using var pipe = new WorkspaceMcpPipe((request, _) => Task.FromResult<string?>(
            request == 2 ? """{"local":[{"status":"waiting"}]}""" : null));
        await WorkspaceMcp.ServeAsync(input, output, WorkspaceMcp.QueryAsync);
        var replies = output.ToString().Split(['\r', '\n'], StringSplitOptions.RemoveEmptyEntries)
            .Select(line => JsonDocument.Parse(line)).ToArray();
        try
        {
            Check(replies.Length == 5 && replies[0].RootElement.GetProperty("result").GetProperty("protocolVersion").GetString() == "2025-11-25",
                "The local MCP server did not negotiate the protocol or incorrectly responded to a notification.");
            Check(replies[1].RootElement.GetProperty("result").GetProperty("tools").GetArrayLength() == 2 &&
                replies[2].RootElement.GetProperty("result").GetProperty("content")[0].GetProperty("text").GetString()!.Contains("waiting"),
                "MCP did not list the local tools or return current agent attention.");
            Check(replies[3].RootElement.GetProperty("result").GetProperty("isError").GetBoolean() &&
                replies[4].RootElement.GetProperty("error").GetProperty("code").GetInt32() == -32602,
                "MCP did not reject unapproved tools or report an unavailable live context.");
        }
        finally { foreach (var reply in replies) reply.Dispose(); }
        Pass("Local MCP negotiates stdio, returns read-only context over a same-user pipe and rejects unsupported actions.");
    }
}
