//! A small MCP server on stdio for Henia's tests: a read-only `echo` tool, a `note` tool
//! that changes something, a `token` tool that says whether `MOCK_TOKEN` is set (never its
//! value), one resource and one prompt. `--modern` speaks only the protocol without a
//! handshake, `--exits` ends at a first message that is not the handshake, `--silent` does
//! not answer what it does not know.

use std::io::{BufRead, Write};

use serde_json::{json, Value};

fn flag(name: &str) -> bool {
    std::env::args().any(|a| a == name)
}

/// The protocol of `2026-07-28`: every request says its version itself.
fn modern_answer(message: &Value) -> Option<Value> {
    let id = message.get("id")?.clone();
    let meta = &message["params"]["_meta"];
    let asked = &meta["io.modelcontextprotocol/protocolVersion"];
    let supported = json!(["2026-07-28"]);
    if asked != "2026-07-28" {
        return Some(
            json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32022,
            "message": "Unsupported protocol version", "data": { "supported": supported, "requested": asked } } }),
        );
    }
    assert!(meta["io.modelcontextprotocol/clientCapabilities"].is_object());
    let mut reply = if message["method"] == "server/discover" {
        json!({ "jsonrpc": "2.0", "id": id, "result": { "supportedVersions": supported, "capabilities": { "tools": {} } } })
    } else {
        answer(message)?
    };
    if let Some(result) = reply.get_mut("result") {
        result["resultType"] = json!("complete");
    }
    Some(reply)
}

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
        _ if flag("--silent") => return None,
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
    let mut first = true;
    for line in stdin.lock().lines() {
        let Ok(line) = line else { break };
        let Ok(message) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        if flag("--exits") && std::mem::take(&mut first) && message["method"] != "initialize" {
            std::process::exit(1);
        }
        let reply = if flag("--modern") {
            modern_answer(&message)
        } else {
            answer(&message)
        };
        if let Some(reply) = reply {
            let _ = writeln!(out, "{reply}");
            let _ = out.flush();
        }
    }
}
