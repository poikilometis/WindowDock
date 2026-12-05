use std::io::{self, BufRead, Write};
use std::path::Path;

use serde_json::{Value, json};
use windowdock_agent::{ContextQuery, query_context};

const MAX_REQUEST_BYTES: usize = 16 * 1024;
const MAX_NESTING: usize = 16;
const PROTOCOL_VERSION: &str = "2025-11-25";

const WORKSPACES: &str = "list_workspaces";
const ATTENTION: &str = "list_agent_attention";

pub fn serve(
    input: impl BufRead,
    output: impl Write,
    install_dir: &Path,
    profile: &Path,
    unavailable: &str,
) -> io::Result<()> {
    serve_with(input, output, unavailable, |query| {
        query_context(install_dir, profile, query).ok().flatten()
    })
}

/// VS Code launches the same executable with a separate stdio session.
pub fn vscode_configuration(executable: &Path, profile: &Path) -> io::Result<String> {
    let invalid_path =
        || io::Error::other("The path is not representable in a VS Code configuration.");
    let executable = executable.to_str().ok_or_else(invalid_path)?;
    let profile = profile.to_str().ok_or_else(invalid_path)?;
    Ok(serde_json::to_string_pretty(&json!({
        "servers": {
            "windowdock": {
                "type": "stdio",
                "command": executable,
                "args": ["--workspace-mcp", "--data-dir", profile]
            }
        }
    }))
    .expect("static configuration fields serialize to JSON"))
}

fn serve_with(
    mut input: impl BufRead,
    mut output: impl Write,
    unavailable: &str,
    mut query: impl FnMut(ContextQuery) -> Option<String>,
) -> io::Result<()> {
    let mut buffer = Vec::new();
    loop {
        buffer.clear();
        let Some(oversized) = frame(&mut input, &mut buffer)? else {
            return Ok(());
        };
        let reply = if oversized {
            Some(error(Value::Null, -32700, "Request exceeds size limit"))
        } else if buffer.iter().all(u8::is_ascii_whitespace) {
            None
        } else {
            match serde_json::from_slice::<Value>(&buffer) {
                Ok(request) if depth(&request) <= MAX_NESTING => {
                    handle(&request, unavailable, &mut query)
                }
                _ => Some(error(Value::Null, -32700, "Invalid JSON")),
            }
        };
        if let Some(reply) = reply {
            serde_json::to_writer(&mut output, &reply)?;
            output.write_all(b"\n")?;
            output.flush()?;
        }
    }
}

/// Discard an oversized line in bounded chunks so the next request can still be served.
fn frame(input: &mut impl BufRead, frame: &mut Vec<u8>) -> io::Result<Option<bool>> {
    let mut oversized = false;
    loop {
        let chunk = input.fill_buf()?;
        if chunk.is_empty() {
            return Ok((oversized || !frame.is_empty()).then_some(oversized));
        }
        let newline = chunk.iter().position(|byte| *byte == b'\n');
        let bytes = newline.unwrap_or(chunk.len());
        if bytes > MAX_REQUEST_BYTES - frame.len() {
            oversized = true;
        }
        if !oversized {
            frame.extend_from_slice(&chunk[..bytes]);
        }
        input.consume(bytes + usize::from(newline.is_some()));
        if newline.is_some() {
            return Ok(Some(oversized));
        }
    }
}

fn depth(value: &Value) -> usize {
    match value {
        Value::Array(values) => values.iter().map(depth).max().unwrap_or(0) + 1,
        Value::Object(values) => values.values().map(depth).max().unwrap_or(0) + 1,
        _ => 0,
    }
}

fn handle(
    request: &Value,
    unavailable: &str,
    query: impl FnOnce(ContextQuery) -> Option<String>,
) -> Option<Value> {
    let method = request.get("method").and_then(Value::as_str);
    if request.get("jsonrpc").and_then(Value::as_str) != Some("2.0") || method.is_none() {
        return Some(error(Value::Null, -32600, "Invalid request"));
    }
    let id = request.get("id")?.clone();
    if !id.is_string() && !id.is_number() {
        return Some(error(Value::Null, -32600, "Invalid ID"));
    }
    let params = &request["params"];
    let result = match method? {
        "initialize" => {
            let version = params["protocolVersion"]
                .as_str()
                .filter(|value| *value == "2025-06-18")
                .unwrap_or(PROTOCOL_VERSION);
            json!({
                "protocolVersion": version,
                "capabilities": { "tools": { "listChanged": false } },
                "serverInfo": { "name": "windowdock", "version": env!("CARGO_PKG_VERSION") }
            })
        }
        "ping" => json!({}),
        "tools/list" => json!({
            "tools": [
                tool(WORKSPACES, "List WindowDock workspaces and panel counts."),
                tool(ATTENTION, "List agents currently waiting or reporting errors in WindowDock.")
            ]
        }),
        "tools/call" => {
            let query_type = match params["name"].as_str() {
                Some(WORKSPACES) => ContextQuery::Workspaces,
                Some(ATTENTION) => ContextQuery::AgentAttention,
                _ => return Some(error(id, -32602, "Unknown tool")),
            };
            if params.get("arguments").is_some_and(|arguments| {
                !arguments.as_object().is_some_and(|value| value.is_empty())
            }) {
                return Some(error(id, -32602, "This tool takes no arguments"));
            }
            let data = query(query_type);
            json!({
                "content": [{ "type": "text", "text": data.as_deref().unwrap_or(unavailable) }],
                "isError": data.is_none()
            })
        }
        _ => return Some(error(id, -32601, "Method not found")),
    };
    Some(json!({ "jsonrpc": "2.0", "id": id, "result": result }))
}

fn tool(name: &str, description: &str) -> Value {
    json!({
        "name": name,
        "description": description,
        "inputSchema": { "type": "object", "properties": {}, "additionalProperties": false },
        "annotations": { "readOnlyHint": true, "destructiveHint": false, "openWorldHint": false }
    })
}

fn error(id: Value, code: i32, message: &str) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stdio_handles_notifications_bounds_and_two_read_only_tools() {
        let mut input = " ".repeat(MAX_REQUEST_BYTES + 1);
        input.push_str(
            r#"
{"jsonrpc":"2.0","method":"initialize","params":{"protocolVersion":"2025-06-18"},"id":1}
{"jsonrpc":"2.0","method":"notifications/initialized"}
{"jsonrpc":"2.0","method":"tools/list","id":"tools"}
{"jsonrpc":"2.0","method":"tools/call","params":{"name":"list_agent_attention"},"id":3}
{"jsonrpc":"2.0","method":"tools/call","params":{"name":"list_workspaces","arguments":{"unexpected":1}},"id":4}
{"jsonrpc":"2.0","method":"tools/call","params":{"name":"list_workspaces","arguments":{}},"id":5}
{"jsonrpc":"2.0","method":"tools/call","params":{"name":"shell"},"id":6}
"#,
        );
        let mut output = Vec::new();
        serve_with(input.as_bytes(), &mut output, "disabled", |query| {
            (query == ContextQuery::AgentAttention)
                .then(|| r#"{"local":["résumé"],"cloud":[]}"#.into())
        })
        .unwrap();
        let frames: Vec<Value> = String::from_utf8(output)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(frames.len(), 7);
        assert_eq!(frames[0]["error"]["code"], -32700);
        assert_eq!(frames[1]["result"]["protocolVersion"], "2025-06-18");
        assert_eq!(frames[2]["id"], "tools");
        assert_eq!(frames[2]["result"]["tools"].as_array().unwrap().len(), 2);
        assert_eq!(
            frames[2]["result"]["tools"][0]["annotations"]["readOnlyHint"],
            true
        );
        assert!(
            frames[3]["result"]["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains("résumé")
        );
        assert_eq!(frames[4]["error"]["code"], -32602);
        assert_eq!(frames[5]["result"]["isError"], true);
        assert_eq!(frames[6]["error"]["code"], -32602);
    }

    #[test]
    fn vscode_command_keeps_unicode_and_space_in_separate_arguments() {
        let exe = Path::new(r"C:\Program Files\WindowDock\WindowDock.exe");
        let profile = Path::new(r"B:\Profiles\Work Résumé");
        let config: Value =
            serde_json::from_str(&vscode_configuration(exe, profile).unwrap()).unwrap();
        let tool = &config["servers"]["windowdock"];
        assert_eq!(tool["type"], "stdio");
        assert_eq!(tool["command"], exe.to_str().unwrap());
        assert_eq!(
            tool["args"],
            json!(["--workspace-mcp", "--data-dir", profile.to_str().unwrap()])
        );
    }
}
