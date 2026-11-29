//! A small MCP server on stdio for Henia's tests: a read-only `echo` tool, a `note` tool
//! that changes something, a `token` tool that says whether `MOCK_TOKEN` is set (never its
//! value), one resource and one prompt.

use std::io::{BufRead, Write};

use serde_json::{json, Value};

/// The answer to one request, `None` for notifications.
fn answer(message: &Value) -> Option<Value> {
    if message["method"] == "initialize" && std::env::args().any(|a| a == "--init-error") {
        return Some(
            json!({"jsonrpc":"2.0", "id":message["id"], "error":{"code":-32603, "message":"mock init failure"}}),
        );
    }
    let id = message.get("id")?.clone();
    let params = &message["params"];
    let result = match message["method"].as_str().unwrap_or_default() {
        "initialize" => json!({
            "protocolVersion": "2025-06-18",
            "capabilities": { "tools": {}, "resources": {}, "prompts": {} },
            "serverInfo": { "name": "mock", "version": "1" }
        }),
        "tools/list" => json!({ "tools": [
            { "name": "echo", "description": "Repeats the text", "annotations": { "readOnlyHint": true },
              "inputSchema": { "type": "object", "properties": { "text": { "type": "string" } } } },
            { "name": "note", "description": "Writes a note",
              "inputSchema": { "type": "object", "properties": { "text": { "type": "string" } } } },
            { "name": "token", "description": "Whether the token is set", "annotations": { "readOnlyHint": true }, "inputSchema": { "type": "object" } }
        ] }),
        "tools/call" => {
            let text = params["arguments"]["text"].as_str().unwrap_or_default();
            match params["name"].as_str() {
                Some("echo") => {
                    json!({ "content": [{ "type": "text", "text": format!("echo: {text}") }] })
                }
                Some("note") => {
                    json!({ "content": [{ "type": "text", "text": format!("noted: {text}") }] })
                }
                Some("token") => {
                    let set = std::env::var("MOCK_TOKEN")
                        .map(|v| !v.is_empty())
                        .unwrap_or(false);
                    json!({ "content": [{ "type": "text", "text": if set { "token set" } else { "token missing" } }] })
                }
                _ => {
                    json!({ "content": [{ "type": "text", "text": "no such tool" }], "isError": true })
                }
            }
        }
        "resources/list" => json!({ "resources": [
            { "uri": "mock://readme", "name": "Readme", "mimeType": "text/plain" }
        ] }),
        "resources/read" => {
            json!({ "contents": [{ "uri": params["uri"], "text": "The readme text." }] })
        }
        "prompts/list" => json!({ "prompts": [
            { "name": "review", "description": "Review a file", "arguments": [{ "name": "file", "required": true }] }
        ] }),
        "prompts/get" => json!({ "messages": [{ "role": "user", "content": {
            "type": "text", "text": format!("Please review {}.", params["arguments"]["file"].as_str().unwrap_or("?"))
        } }] }),
        "ping" => json!({}),
        other => {
            return Some(
                json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32601, "message": format!("unknown {other}") } }),
            )
        }
    };
    Some(json!({ "jsonrpc": "2.0", "id": id, "result": result }))
}

fn main() {
    let stdin = std::io::stdin();
    let mut out = std::io::stdout();
    for line in stdin.lock().lines() {
        let Ok(line) = line else { break };
        let Ok(message) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        if let Some(reply) = answer(&message) {
            let _ = writeln!(out, "{reply}");
            let _ = out.flush();
        }
    }
}
