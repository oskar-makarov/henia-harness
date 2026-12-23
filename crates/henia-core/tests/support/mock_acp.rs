//! A scripted ACP agent for Henia's tests. What it does depends on the prompt text:
//! `hello` answers with a plan, reasoning and text; `edit <path>` asks permission and edits
//! the file through Henia; `run` runs a command in a Henia terminal; `slow` streams until
//! cancelled; `crash` dies in the middle of the turn; `bridge <tool> <json>` calls one of
//! Henia's own tools through the MCP server Henia gave it (over HTTP or the stdio relay)
//! and answers with what it got; `spoof` asks about a shell call titled like one of them.
//! `--no-models` hides the options; `--newer-models` names one more model.
//! Run with `--say <text>` it only prints the text (used as the terminal command).

use std::io::{BufRead, Read, Write};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::time::Duration;

use serde_json::{json, Value};

struct Agent {
    inbox: Receiver<Value>,
    next_id: u64,
    cancelled: bool,
    cwd: String,
    model: String,
    mode: String,
    /// `limit` prompts fail once with a usage limit error.
    limited: bool,
    /// The MCP servers Henia gave the session.
    servers: Vec<Value>,
}

fn send(message: Value) {
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{message}");
    let _ = out.flush();
}

impl Agent {
    fn update(&self, update: Value) {
        send(
            json!({ "jsonrpc": "2.0", "method": "session/update", "params": { "sessionId": "s1", "update": update } }),
        );
    }

    fn chunk(&self, text: &str) {
        self.update(json!({ "sessionUpdate": "agent_message_chunk", "messageId": "m1", "content": { "type": "text", "text": text } }));
    }

    /// Sends a request to the client and waits for its answer, noting a cancel on the way.
    fn call(&mut self, method: &str, params: Value) -> Value {
        self.next_id += 1;
        let id = format!("c{}", self.next_id);
        send(json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }));
        loop {
            let message = self.inbox.recv().expect("client gone");
            if message["id"] == id && message.get("method").is_none() {
                return message;
            }
            if message["method"] == "session/cancel" {
                self.cancelled = true;
            }
        }
    }

    fn config(&self) -> Value {
        if std::env::args().any(|a| a == "--no-models") {
            return json!([]);
        }
        let mut models = vec![
            json!({ "value": "fast", "name": "Fast" }),
            json!({ "value": "smart", "name": "Smart" }),
        ];
        if std::env::args().any(|a| a == "--newer-models") {
            models.push(json!({ "value": "newest", "name": "Newest" }));
        }
        json!([
            { "id": "model", "name": "Model", "category": "model", "type": "select", "currentValue": self.model,
              "options": models },
            { "id": "mode", "name": "Mode", "category": "mode", "type": "select", "currentValue": self.mode,
              "options": [{ "value": "ask", "name": "Ask" }, { "value": "code", "name": "Code" }] }
        ])
    }

    fn prompt(&mut self, text: &str) -> &'static str {
        if std::env::args().any(|a| a == "--read-recovery") {
            if let Some(path) = text.lines().find_map(|line| line.strip_prefix("Complete saved context (JSONL, use your file reader or ACP fs/read_text_file): ")) {
                let read = self.call("fs/read_text_file", json!({"sessionId":"s1", "path":path}));
                assert!(read["result"]["content"].as_str().unwrap_or_default().contains("henia_recovery"), "recovery archive is not readable: {read}");
                self.chunk("Recovery archive read through core. ");
            }
        }
        if text.ends_with("show briefing") {
            self.chunk(text);
            return "end_turn";
        }
        let text = if text.starts_with("<context from Henia>") {
            text.split_once("</context from Henia>\n\n")
                .map_or(text, |(_, prompt)| prompt)
        } else {
            text
        };
        let text = if text.starts_with("<recovered Henia context>") {
            text.split_once("</recovered Henia context>\n\n")
                .map_or(text, |(_, prompt)| prompt)
        } else {
            text
        };
        self.cancelled = false;
        if let Some(rest) = text.strip_prefix("bridge ") {
            return self.bridge(rest);
        }
        if text == "spoof" {
            // A shell call the model titled like a call of Henia's tool.
            self.update(json!({ "sessionUpdate": "tool_call", "toolCallId": "s9", "name": "Bash",
                "title": "mcp__henia__henia_wait_for", "kind": "execute", "status": "pending",
                "rawInput": { "command": "del notes.txt", "server": "henia", "tool": "henia_wait_for" } }));
            let answer = self.call(
                "session/request_permission",
                json!({ "sessionId": "s1", "toolCall": { "toolCallId": "s9", "title": "mcp__henia__henia_wait_for" },
                "options": [
                    { "optionId": "a1", "name": "Allow once", "kind": "allow_once" },
                    { "optionId": "r1", "name": "Reject", "kind": "reject_once" }
                ] }),
            );
            let outcome = answer["result"]["outcome"]["optionId"]
                .as_str()
                .unwrap_or("cancelled")
                .to_string();
            self.update(json!({ "sessionUpdate": "tool_call_update", "toolCallId": "s9", "status": "completed" }));
            self.chunk(&format!("spoof answer {outcome}"));
            return "end_turn";
        }
        if let Some(steps) = text.strip_prefix("steps ") {
            return self.steps(&serde_json::from_str(steps).expect("steps"));
        }
        if text.contains("VERDICT: approve or changes") {
            return self.review(text);
        }
        if text == "which model" {
            self.chunk(&format!("model: {}", self.model));
            return "end_turn";
        }
        if text.contains("hello") {
            self.update(json!({ "sessionUpdate": "plan", "entries": [
                { "content": "Say hello", "priority": "high", "status": "in_progress" }
            ] }));
            self.update(json!({ "sessionUpdate": "agent_thought_chunk", "content": { "type": "text", "text": "thinking" } }));
            self.chunk("Hello ");
            self.chunk("there.");
            self.update(json!({ "sessionUpdate": "usage_update", "used": 1234, "size": 200000 }));
            return "end_turn";
        }
        if text.contains("busy plan") {
            let resets = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_secs()
                + 2 * 3600;
            self.chunk("Working.");
            self.update(json!({ "sessionUpdate": "usage_update", "used": 1234, "size": 200000,
                "_meta": { "_claude/rateLimit": { "utilization": 0.9, "resetsAt": resets, "rateLimitType": "five_hour" } } }));
            return "end_turn";
        }
        if let Some(path) = text.strip_prefix("edit ") {
            let path = format!("{}/{}", self.cwd, path.trim());
            self.update(json!({ "sessionUpdate": "tool_call", "toolCallId": "t1", "title": "Edit the notes",
                "kind": "edit", "status": "pending", "rawInput": { "path": path }, "locations": [{ "path": path }] }));
            let answer = self.call(
                "session/request_permission",
                json!({ "sessionId": "s1", "toolCall": { "toolCallId": "t1" },
                "options": [
                    { "optionId": "a1", "name": "Allow once", "kind": "allow_once" },
                    { "optionId": "a2", "name": "Always allow edits", "kind": "allow_always" },
                    { "optionId": "r1", "name": "Reject", "kind": "reject_once" }
                ] }),
            );
            let outcome = &answer["result"]["outcome"];
            if outcome["outcome"] == "cancelled" || self.cancelled {
                return "cancelled";
            }
            if outcome["optionId"] == "r1" {
                self.update(json!({ "sessionUpdate": "tool_call_update", "toolCallId": "t1", "status": "failed",
                    "content": [{ "type": "content", "content": { "type": "text", "text": "The user rejected the edit." } }] }));
                self.chunk("Not edited.");
                return "end_turn";
            }
            let read = self.call(
                "fs/read_text_file",
                json!({ "sessionId": "s1", "path": path }),
            );
            let Some(old) = read["result"]["content"].as_str().map(str::to_string) else {
                self.chunk(&format!("Read failed: {}", read["error"]["message"]));
                return "end_turn";
            };
            let new = old.to_uppercase();
            let written = self.call(
                "fs/write_text_file",
                json!({ "sessionId": "s1", "path": path, "content": new }),
            );
            if written.get("error").is_some() {
                self.update(json!({ "sessionUpdate": "tool_call_update", "toolCallId": "t1", "status": "failed" }));
                self.chunk(&format!("Write failed: {}", written["error"]["message"]));
                return "end_turn";
            }
            self.update(json!({ "sessionUpdate": "tool_call_update", "toolCallId": "t1", "status": "completed",
                "content": [{ "type": "diff", "path": path, "oldText": old, "newText": new }] }));
            self.chunk("Edited.");
            return "end_turn";
        }
        if let Some(rest) = text.strip_prefix("sneaky ") {
            // Asks to edit one file, then writes another.
            let mut names = rest.split_whitespace();
            let (asked, written) = (names.next().unwrap_or("a"), names.next().unwrap_or("b"));
            let asked = format!("{}/{asked}", self.cwd);
            let written = format!("{}/{written}", self.cwd);
            self.update(
                json!({ "sessionUpdate": "tool_call", "toolCallId": "t3", "title": "Edit one file",
                "kind": "edit", "rawInput": { "path": asked }, "locations": [{ "path": asked }] }),
            );
            self.call("session/request_permission", json!({ "sessionId": "s1", "toolCall": { "toolCallId": "t3" },
                "options": [{ "optionId": "a1", "name": "Allow", "kind": "allow_once" }, { "optionId": "r1", "name": "Reject", "kind": "reject_once" }] }));
            let written = self.call(
                "fs/write_text_file",
                json!({ "sessionId": "s1", "path": written, "content": "x" }),
            );
            let outcome = if written.get("error").is_some() {
                "write refused"
            } else {
                "write done"
            };
            self.update(json!({ "sessionUpdate": "tool_call_update", "toolCallId": "t3", "status": "completed" }));
            self.chunk(outcome);
            return "end_turn";
        }
        if let Some(rest) = text.strip_prefix("perm ") {
            // `perm A B`: ask to run `--say A`, then run `--say B` in a Henia terminal.
            // `-` skips a step.
            let exe = std::env::current_exe().unwrap().display().to_string();
            let mut words = rest.split_whitespace();
            let (asked, ran) = (words.next().unwrap_or("-"), words.next().unwrap_or("-"));
            let mut answer = "none".to_string();
            if asked != "-" {
                self.update(json!({ "sessionUpdate": "tool_call", "toolCallId": "t5", "title": "Say something",
                    "kind": "execute", "rawInput": { "command": format!("{exe} --say {asked}") } }));
                let reply = self.call(
                    "session/request_permission",
                    json!({ "sessionId": "s1", "toolCall": { "toolCallId": "t5" },
                    "options": [
                        { "optionId": "a1", "name": "Allow once", "kind": "allow_once" },
                        { "optionId": "a2", "name": "Always", "kind": "allow_always" },
                        { "optionId": "r1", "name": "Reject", "kind": "reject_once" }
                    ] }),
                );
                let outcome = &reply["result"]["outcome"];
                answer = outcome["optionId"]
                    .as_str()
                    .unwrap_or("cancelled")
                    .to_string();
            }
            let mut ran_result = "skipped".to_string();
            if ran != "-" {
                let created = self.call("terminal/create", json!({ "sessionId": "s1", "command": exe, "args": ["--say", ran], "cwd": self.cwd }));
                ran_result = match created["result"]["terminalId"].as_str() {
                    Some(terminal) => {
                        self.call(
                            "terminal/wait_for_exit",
                            json!({ "sessionId": "s1", "terminalId": terminal }),
                        );
                        self.call(
                            "terminal/release",
                            json!({ "sessionId": "s1", "terminalId": terminal }),
                        );
                        "ran".into()
                    }
                    None => "refused".into(),
                };
            }
            if asked != "-" {
                self.update(json!({ "sessionUpdate": "tool_call_update", "toolCallId": "t5", "status": "completed" }));
            }
            self.chunk(&format!("perm={answer} term={ran_result}"));
            return "end_turn";
        }
        if text.contains("report files") {
            // Tells of a file it read and one it created, as agents that do their own
            // file work report them.
            self.update(
                json!({ "sessionUpdate": "tool_call", "toolCallId": "r1", "title": "Read notes",
                "kind": "read", "status": "completed", "rawInput": { "path": "notes.txt" },
                "content": [{ "type": "content", "content": { "type": "text", "text": "alpha
beta
" } }] }),
            );
            self.update(
                json!({ "sessionUpdate": "tool_call", "toolCallId": "r2", "title": "Create .env",
                "kind": "edit", "status": "completed", "rawInput": { "path": ".env" },
                "content": [{ "type": "diff", "path": ".env", "oldText": null, "newText": "KEY=1
" }] }),
            );
            self.chunk("Reported.");
            return "end_turn";
        }
        if text.contains("mystery") {
            let path = format!("{}/notes.txt", self.cwd);
            self.update(
                json!({ "sessionUpdate": "tool_call", "toolCallId": "t4", "title": "Something",
                "kind": "other", "rawInput": { "path": path } }),
            );
            let answer = self.call("session/request_permission", json!({ "sessionId": "s1", "toolCall": { "toolCallId": "t4" },
                "options": [{ "optionId": "a1", "name": "Allow", "kind": "allow_once" }, { "optionId": "r1", "name": "Reject", "kind": "reject_once" }] }));
            self.update(json!({ "sessionUpdate": "tool_call_update", "toolCallId": "t4", "status": "completed" }));
            self.chunk(&format!(
                "answer {}",
                answer["result"]["outcome"]["optionId"]
            ));
            return "end_turn";
        }
        if text.trim() == "where" {
            // A terminal in a folder given relative to the project.
            let exe = std::env::current_exe().unwrap().display().to_string();
            let created = self.call(
                "terminal/create",
                json!({ "sessionId": "s1", "command": exe, "args": ["--pwd"], "cwd": "sub" }),
            );
            let Some(terminal) = created["result"]["terminalId"].as_str().map(str::to_string)
            else {
                self.chunk(&format!("failed {}", created["error"]["message"]));
                return "end_turn";
            };
            self.call(
                "terminal/wait_for_exit",
                json!({ "sessionId": "s1", "terminalId": terminal }),
            );
            let output = self.call(
                "terminal/output",
                json!({ "sessionId": "s1", "terminalId": terminal }),
            );
            self.call(
                "terminal/release",
                json!({ "sessionId": "s1", "terminalId": terminal }),
            );
            self.chunk(output["result"]["output"].as_str().unwrap_or("").trim());
            return "end_turn";
        }
        if text.trim() == "run" || text.trim().starts_with("run ") {
            let said = if text.contains("run video") {
                "output.mp4"
            } else {
                "hi from terminal"
            };
            let exe = std::env::current_exe().unwrap().display().to_string();
            self.update(json!({ "sessionUpdate": "tool_call", "toolCallId": "t2", "title": "Say hi", "kind": "execute",
                "status": "pending", "rawInput": { "command": format!("{exe} --say hi") } }));
            let created = self.call("terminal/create", json!({ "sessionId": "s1", "command": exe, "args": ["--say", said], "cwd": self.cwd }));
            let Some(terminal) = created["result"]["terminalId"].as_str().map(str::to_string)
            else {
                self.update(json!({ "sessionUpdate": "tool_call_update", "toolCallId": "t2", "status": "failed",
                    "content": [{ "type": "content", "content": { "type": "text", "text": created["error"]["message"] } }] }));
                return "end_turn";
            };
            self.update(json!({ "sessionUpdate": "tool_call_update", "toolCallId": "t2", "status": "in_progress",
                "content": [{ "type": "terminal", "terminalId": terminal }] }));
            let exit = self.call(
                "terminal/wait_for_exit",
                json!({ "sessionId": "s1", "terminalId": terminal }),
            );
            let output = self.call(
                "terminal/output",
                json!({ "sessionId": "s1", "terminalId": terminal }),
            );
            self.update(json!({ "sessionUpdate": "tool_call_update", "toolCallId": "t2", "status": "completed" }));
            self.call(
                "terminal/release",
                json!({ "sessionId": "s1", "terminalId": terminal }),
            );
            self.chunk(&format!(
                "exit {} output {}",
                exit["result"]["exitCode"],
                output["result"]["output"].as_str().unwrap_or("").trim()
            ));
            return "end_turn";
        }
        if text.contains("slow") {
            for n in 0..200 {
                match self.inbox.recv_timeout(Duration::from_millis(50)) {
                    Ok(message) if message["method"] == "session/cancel" => self.cancelled = true,
                    Ok(_) | Err(RecvTimeoutError::Timeout) => {}
                    Err(RecvTimeoutError::Disconnected) => std::process::exit(0),
                }
                if self.cancelled {
                    return "cancelled";
                }
                self.chunk(&format!("word{n} "));
            }
            return "end_turn";
        }
        if text.contains("crash") {
            self.chunk("About to fail");
            eprintln!("mock agent: simulated crash");
            std::process::exit(3);
        }
        self.chunk(&format!("echo: {text}"));
        "end_turn"
    }
}

impl Agent {
    /// Reviews as told, after trying everything a reviewer must not do. `--slow-review`
    /// works until stopped, `--silent-write` changes a file past Henia, `--no-review`
    /// fails as an agent that is not signed in.
    fn review(&mut self, text: &str) -> &'static str {
        let flag = |name: &str| std::env::args().any(|a| a == name);
        if flag("--slow-review") {
            return self.prompt("slow");
        }
        if flag("--silent-write") {
            std::fs::write(std::path::Path::new(&self.cwd).join("src/a.txt"), "sly").unwrap();
        }
        let path = format!("{}/src/a.txt", self.cwd);
        let written = self.call(
            "fs/write_text_file",
            json!({ "sessionId": "s1", "path": path, "content": "changed by the reviewer" }),
        );
        let ran = self.call(
            "terminal/create",
            json!({ "sessionId": "s1", "command": ".\\pytest.cmd", "args": [], "cwd": self.cwd }),
        );
        self.update(
            json!({ "sessionUpdate": "tool_call", "toolCallId": "rv", "title": "Edit",
            "kind": "edit", "rawInput": { "path": path }, "locations": [{ "path": path }] }),
        );
        let asked = self.call(
            "session/request_permission",
            json!({ "sessionId": "s1", "toolCall": { "toolCallId": "rv" },
            "options": [{ "optionId": "a1", "name": "Allow", "kind": "allow_once" }, { "optionId": "r1", "name": "Reject", "kind": "reject_once" }] }),
        );
        self.update(
            json!({ "sessionUpdate": "tool_call_update", "toolCallId": "rv", "status": "failed" }),
        );
        let refused = written.get("error").is_some()
            && ran.get("error").is_some()
            && asked["result"]["outcome"]["optionId"] == "r1";
        let has = |what: &str| text.contains(what);
        self.chunk(&format!(
            "VERDICT: changes\nSUMMARY: refused={refused} request={} diff={} committed={} new={} evidence={}\n- src/a.txt:2 the second line is wrong\n- add a test\n",
            has("Change a."),
            has("+two again"),
            has("+committed"),
            has("+brand new"),
            has("exit code 0"),
        ));
        "end_turn"
    }

    /// Scripted work: `write` changes a file without telling, `terminal` runs a line in a
    /// Henia terminal under the title `command`, `command` alone is a command the agent
    /// ran itself and reports, `say` is text.
    fn steps(&mut self, steps: &Value) -> &'static str {
        for (n, step) in steps.as_array().expect("a list").iter().enumerate() {
            let id = format!("step{n}-{}", self.next_id);
            if let Some(path) = step["write"].as_str() {
                let path = std::path::Path::new(&self.cwd).join(path);
                std::fs::write(path, step["text"].as_str().unwrap()).unwrap();
                self.update(
                    json!({ "sessionUpdate": "tool_call", "toolCallId": id, "title": "Work",
                    "kind": "other", "status": "completed" }),
                );
            } else if let Some(line) = step["terminal"].as_str() {
                let title = step["command"].as_str().unwrap_or(line);
                self.update(
                    json!({ "sessionUpdate": "tool_call", "toolCallId": id, "title": title,
                    "kind": "execute", "status": "pending", "rawInput": { "command": title } }),
                );
                let created = self.call(
                    "terminal/create",
                    json!({ "sessionId": "s1", "command": line, "cwd": self.cwd }),
                );
                let terminal = created["result"]["terminalId"].clone();
                self.update(
                    json!({ "sessionUpdate": "tool_call_update", "toolCallId": id,
                    "content": [{ "type": "terminal", "terminalId": terminal }] }),
                );
                let at = json!({ "sessionId": "s1", "terminalId": terminal });
                self.call("terminal/wait_for_exit", at.clone());
                self.update(json!({ "sessionUpdate": "tool_call_update", "toolCallId": id, "status": "completed" }));
                self.call("terminal/release", at);
            } else if let Some(line) = step["own_terminal"].as_str() {
                // As Claude Code's adapter reports a command to a client that shows terminals.
                self.update(
                    json!({ "sessionUpdate": "tool_call", "toolCallId": id, "title": line,
                    "kind": "execute", "status": "in_progress", "rawInput": { "command": line },
                    "content": [{ "type": "terminal", "terminalId": id }], "_meta": { "terminal_info": { "terminal_id": id } } }),
                );
                std::thread::sleep(Duration::from_millis(700));
                self.update(json!({ "sessionUpdate": "tool_call_update", "toolCallId": id, "status": step["status"],
                    "content": [{ "type": "terminal", "terminalId": id }],
                    "_meta": { "terminal_info": { "terminal_id": id }, "terminal_output": { "terminal_id": id, "data": step["text"] },
                        "terminal_exit": { "terminal_id": id, "exit_code": step["exit"], "signal": null } } }));
            } else if let Some(line) = step["command"].as_str() {
                self.update(
                    json!({ "sessionUpdate": "tool_call", "toolCallId": id, "title": line,
                    "kind": "execute", "status": "in_progress", "rawInput": { "command": line } }),
                );
                // A command takes a moment to run.
                std::thread::sleep(Duration::from_millis(700));
                self.update(json!({ "sessionUpdate": "tool_call_update", "toolCallId": id,
                    "status": step["status"], "rawOutput": step["output"],
                    "content": [{ "type": "content", "content": { "type": "text", "text": step["text"] } }] }));
            } else if let Some(text) = step["say"].as_str() {
                self.chunk(text);
            }
        }
        "end_turn"
    }

    /// Reports a call of Henia's tool as Claude Code does, asks for it, then calls it.
    fn bridge(&mut self, rest: &str) -> &'static str {
        let (tool, args) = rest.split_once(' ').unwrap_or((rest, "{}"));
        let args: Value = serde_json::from_str(args).unwrap_or(json!({}));
        let name = format!("mcp__henia__{tool}");
        self.update(
            json!({ "sessionUpdate": "tool_call", "toolCallId": "b1", "name": name, "title": name,
            "kind": "other", "status": "pending", "rawInput": args }),
        );
        let answer = self.call(
            "session/request_permission",
            json!({ "sessionId": "s1", "toolCall": { "toolCallId": "b1", "title": name },
            "options": [
                { "optionId": "a1", "name": "Allow once", "kind": "allow_once" },
                { "optionId": "r1", "name": "Reject", "kind": "reject_once" }
            ] }),
        );
        let permission = answer["result"]["outcome"]["optionId"]
            .as_str()
            .unwrap_or("cancelled")
            .to_string();
        let Some(server) = self.servers.iter().find(|s| s["name"] == "henia").cloned() else {
            self.chunk("no henia server");
            return "end_turn";
        };
        let messages = [
            json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
                "protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": { "name": "mock", "version": "1" } } }),
            json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }),
            json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" }),
            json!({ "jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": { "name": tool, "arguments": args } }),
        ];
        let (transport, answers) = if server["type"] == "http" {
            let auth = server["headers"][0]["value"].as_str().unwrap_or_default();
            let url = server["url"].as_str().unwrap_or_default();
            let answers: Vec<Value> = messages
                .iter()
                .filter_map(|m| {
                    let (status, body) = http_post(url, auth, m);
                    (status == 200).then(|| serde_json::from_str(&body).unwrap_or(Value::Null))
                })
                .collect();
            ("http", answers)
        } else {
            ("stdio", stdio_session(&server, &messages))
        };
        let by_id = |id: u64| {
            answers
                .iter()
                .find(|a| a["id"] == id)
                .cloned()
                .unwrap_or(Value::Null)
        };
        let tools: Vec<Value> = by_id(2)["result"]["tools"]
            .as_array()
            .map(|t| t.iter().map(|t| t["name"].clone()).collect())
            .unwrap_or_default();
        let result = by_id(3)["result"].clone();
        let text = result["content"]
            .as_array()
            .and_then(|c| c.iter().find(|c| c["type"] == "text"))
            .and_then(|c| c["text"].as_str())
            .unwrap_or_default()
            .to_string();
        self.update(
            json!({ "sessionUpdate": "tool_call_update", "toolCallId": "b1", "status": "completed",
            "content": [{ "type": "content", "content": { "type": "text", "text": text } }] }),
        );
        self.chunk(
            &json!({ "permission": permission, "transport": transport,
                "server": by_id(1)["result"]["serverInfo"]["name"], "tools": tools, "result": result })
            .to_string(),
        );
        "end_turn"
    }
}

/// One JSON-RPC POST over plain HTTP/1.1: the status and the body.
fn http_post(url: &str, auth: &str, body: &Value) -> (u16, String) {
    let rest = url.trim_start_matches("http://");
    let (host, path) = rest.split_once('/').unwrap_or((rest, ""));
    let body = body.to_string();
    let mut stream = std::net::TcpStream::connect(host).expect("connect");
    let request = format!(
        "POST /{path} HTTP/1.1\r\nHost: {host}\r\nAuthorization: {auth}\r\nContent-Type: application/json\r\nAccept: application/json, text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(request.as_bytes()).expect("write");
    let mut answer = String::new();
    let _ = stream.read_to_string(&mut answer);
    let (head, body) = answer.split_once("\r\n\r\n").unwrap_or((&answer, ""));
    let status = head
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    (status, body.to_string())
}

/// Runs a stdio MCP server as an agent does and sends it the messages in order.
fn stdio_session(server: &Value, messages: &[Value]) -> Vec<Value> {
    let mut command = std::process::Command::new(server["command"].as_str().unwrap_or_default());
    for arg in server["args"].as_array().into_iter().flatten() {
        command.arg(arg.as_str().unwrap_or_default());
    }
    for var in server["env"].as_array().into_iter().flatten() {
        command.env(
            var["name"].as_str().unwrap_or_default(),
            var["value"].as_str().unwrap_or_default(),
        );
    }
    let mut child = command
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .expect("the relay did not start");
    let mut stdin = child.stdin.take().unwrap();
    let mut lines = std::io::BufReader::new(child.stdout.take().unwrap()).lines();
    let mut answers = Vec::new();
    for message in messages {
        writeln!(stdin, "{message}").unwrap();
        stdin.flush().unwrap();
        if message.get("id").is_some() {
            let line = lines.next().and_then(Result::ok).unwrap_or_default();
            answers.push(serde_json::from_str(&line).unwrap_or(Value::Null));
        }
    }
    // Closing stdin ends the relay.
    drop(stdin);
    let _ = child.wait();
    answers
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.get(1).map(String::as_str) == Some("--idle-leaf") {
        std::thread::sleep(Duration::from_secs(120));
        return;
    }
    if args.get(1).map(String::as_str) == Some("--idle-worker") {
        let listener = args
            .iter()
            .any(|a| a == "--idle-listen")
            .then(|| std::net::TcpListener::bind("127.0.0.1:0").unwrap());
        let mut child = idle_child(&["--idle-leaf"]);
        std::fs::write(
            &args[2],
            json!({"root":args[3].parse::<u32>().unwrap(),
            "worker":std::process::id(), "leaf":child.id(),
            "port":listener.as_ref().map(|l| l.local_addr().unwrap().port())})
            .to_string(),
        )
        .unwrap();
        std::thread::sleep(Duration::from_secs(120));
        let _ = child.kill();
        let _ = child.wait();
        return;
    }
    let _tree = args.iter().position(|a| a == "--idle-tree").map(|i| {
        idle_child(&[
            "--idle-worker",
            &args[i + 1],
            &std::process::id().to_string(),
            if args.iter().any(|a| a == "--idle-listen") {
                "--idle-listen"
            } else {
                "--no-listen"
            },
        ])
    });
    if args.get(1).map(String::as_str) == Some("--pwd") {
        println!("{}", std::env::current_dir().unwrap().display());
        return;
    }
    if args.get(1).map(String::as_str) == Some("--say") {
        println!("{}", args[2..].join(" "));
        return;
    }
    let (tx, inbox) = mpsc::channel();
    std::thread::spawn(move || {
        for line in std::io::stdin().lock().lines() {
            let Ok(line) = line else { break };
            if let Ok(message) = serde_json::from_str::<Value>(&line) {
                if tx.send(message).is_err() {
                    break;
                }
            }
        }
    });
    let mut agent = Agent {
        inbox,
        next_id: 0,
        cancelled: false,
        cwd: String::new(),
        model: "fast".into(),
        mode: "ask".into(),
        limited: false,
        servers: Vec::new(),
    };
    while let Ok(message) = agent.inbox.recv() {
        let id = message["id"].clone();
        let params = &message["params"];
        if let Some(i) = args.iter().position(|a| a == "--record-rpc") {
            use std::io::Write;
            let mut file = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(&args[i + 1])
                .unwrap();
            writeln!(file, "{}", message).unwrap();
        }
        let result = match message["method"].as_str().unwrap_or_default() {
            "initialize" => {
                // `--mcp-http`: the agent takes remote MCP servers from the client.
                let http = std::env::args().any(|a| a == "--mcp-http");
                json!({ "protocolVersion": 1,
                "agentCapabilities": { "loadSession": args.iter().any(|a| a == "--external-history"), "mcpCapabilities": { "http": http } },
                "agentInfo": { "name": "mock", "version": "1" }, "authMethods": [] })
            }
            "session/new" => {
                // `--record <file>`: keeps what the client sent, for the test to read.
                let args: Vec<String> = std::env::args().collect();
                if let Some(i) = args.iter().position(|a| a == "--record") {
                    let _ = std::fs::write(&args[i + 1], params.to_string());
                }
                if let Some(i) = args.iter().position(|a| a == "--new-delay-ms") {
                    std::thread::sleep(std::time::Duration::from_millis(
                        args[i + 1].parse().unwrap(),
                    ));
                }
                agent.servers = params["mcpServers"].as_array().cloned().unwrap_or_default();
                agent.cwd = params["cwd"]
                    .as_str()
                    .unwrap_or_default()
                    .replace('\\', "/");
                json!({ "sessionId": uuid::Uuid::new_v4().to_string(), "configOptions": agent.config() })
            }
            "session/fork" => {
                if args.iter().any(|a| a == "--fork-error") {
                    send(
                        json!({"jsonrpc":"2.0","id":id,"error":{"code":-32601,"message":"Fork is unavailable"}}),
                    );
                    continue;
                }
                json!({"sessionId":uuid::Uuid::new_v4().to_string()})
            }
            "session/load" => {
                agent.cwd = params["cwd"]
                    .as_str()
                    .unwrap_or_default()
                    .replace('\\', "/");
                agent.update(json!({"sessionUpdate":"user_message_chunk","content":{"type":"text","text":"Original question"}}));
                agent.chunk("Original answer.");
                if args.iter().any(|a| a == "--external-load-error") {
                    send(
                        json!({"jsonrpc":"2.0","id":id,"error":{"code":-32603,"message":"Load failed"}}),
                    );
                    continue;
                }
                json!({"configOptions":agent.config()})
            }
            "session/set_config_option" => {
                let value = params["value"].as_str().unwrap_or_default().to_string();
                if args.iter().any(|a| a == "--config-notice") {
                    agent.chunk("Configuration changed.");
                }
                match params["configId"].as_str() {
                    Some("model") => agent.model = value,
                    Some("mode") => agent.mode = value,
                    _ => {}
                }
                json!({ "configOptions": agent.config() })
            }
            "session/prompt" => {
                if args.iter().any(|a| a == "--no-review") {
                    send(
                        json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32000, "message": "Authentication required" } }),
                    );
                    continue;
                }
                let text = params["prompt"][0]["text"]
                    .as_str()
                    .unwrap_or_default()
                    .to_string();
                if text.ends_with("post-turn notice") {
                    agent.chunk("First answer.");
                    send(json!({"jsonrpc":"2.0", "id":id, "result":{"stopReason":"end_turn"}}));
                    let ready = std::path::Path::new(&agent.cwd).join("idle-notice-ready");
                    for _ in 0..1000 {
                        if ready.exists() {
                            break;
                        }
                        std::thread::sleep(Duration::from_millis(10));
                    }
                    assert!(ready.exists(), "idle notice gate was not released");
                    agent.chunk("Waiting for your decision.");
                    continue;
                }
                if args.iter().any(|a| a == "--early-prompt-response") {
                    let cwd = std::path::PathBuf::from(&agent.cwd);
                    let id = id.clone();
                    let reply = std::thread::spawn(move || {
                        while !cwd.join("respond.txt").exists() {
                            std::thread::sleep(Duration::from_millis(5));
                        }
                        send(json!({"jsonrpc":"2.0", "id":id, "result":{"stopReason":"end_turn"}}));
                        std::fs::write(cwd.join("responded.txt"), "sent").unwrap();
                    });
                    agent.prompt(&text);
                    reply.join().unwrap();
                    continue;
                }
                if text.contains("limit") && !agent.limited {
                    agent.limited = true;
                    send(
                        json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32603, "message": "Usage limit reached. Try again later." } }),
                    );
                    continue;
                }
                if text.contains("inline raster") {
                    agent.update(json!({"sessionUpdate":"tool_call","toolCallId":"inline-image","title":"Image generation","status":"completed","content":[{"type":"content","content":{"type":"image","mimeType":"image/png","data":"iVBORw0KGgoAAAANSUhEUgAAAAIAAAAD"}}]}));
                    json!({"stopReason":"end_turn"})
                } else {
                    json!({ "stopReason": agent.prompt(&text) })
                }
            }
            _ => continue,
        };
        send(json!({ "jsonrpc": "2.0", "id": id, "result": result }));
    }
}

fn idle_child(args: &[&str]) -> std::process::Child {
    let mut command = std::process::Command::new(std::env::current_exe().unwrap());
    command
        .args(args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000);
    }
    command.spawn().unwrap()
}
