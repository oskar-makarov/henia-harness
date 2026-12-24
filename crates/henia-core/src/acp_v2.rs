//! Version 2 of the Agent Client Protocol beside version 1.
//!
//! The rest of Henia works with the updates of version 1. An [`Adapter`] keeps what
//! version 2 leaves to the client (messages and tool calls are patched by id, terminals and
//! the state of the turn come as updates of their own) and turns it into those updates.
//! What has no counterpart in Henia (notices, child sessions, markdown plans) is left out.

use std::collections::{HashMap, HashSet};

use base64::Engine as _;
use serde_json::{json, Value};
use tokio::sync::oneshot;

use crate::acp::{Connection, RpcError};

/// The versions Henia speaks.
pub(crate) const VERSIONS: [u64; 2] = [1, 2];
/// `initialize`: no version at or below the one asked for.
pub(crate) const UNSUPPORTED_VERSION: i64 = -32022;
/// A request that was cancelled, such as a prompt the agent never took in.
const CANCELLED: i64 = -32800;

pub(crate) fn supported(version: u64) -> bool {
    VERSIONS.contains(&version)
}

/// Version 2 is a preview, and the protocol's authors ask clients to leave it to the user
/// whether it is asked for: without `HENIA_ACP_V2=1` it is used with agents that speak
/// nothing else.
pub(crate) fn newest_first() -> bool {
    std::env::var("HENIA_ACP_V2").is_ok_and(|v| v == "1")
}

/// The parameters of `initialize`. A request for version 2 has the fields of version 1 too:
/// an agent that knows only that one reads them, and others ignore what they do not know.
fn hello(version: u64, capabilities: &Value) -> Value {
    let info = json!({ "name": "henia", "title": "Henia", "version": env!("CARGO_PKG_VERSION") });
    let mut params = json!({
        "protocolVersion": version,
        "clientCapabilities": capabilities,
        "clientInfo": info,
    });
    if version >= 2 {
        params["info"] = info;
        params["capabilities"] = json!({});
    }
    params
}

/// Greets the agent. Returns the version it chose and its answer; the caller checks that
/// the version is a supported one.
pub(crate) async fn initialize(
    conn: &Connection,
    capabilities: &Value,
    newest_first: bool,
) -> Result<(u64, Value), RpcError> {
    let [old, new] = VERSIONS;
    let (first, second) = if newest_first { (new, old) } else { (old, new) };
    let answer = match conn.request("initialize", hello(first, capabilities)).await {
        // Older agents may answer an unknown version with any error.
        Err(e) if e.code == UNSUPPORTED_VERSION || newest_first => {
            conn.request("initialize", hello(second, capabilities))
                .await?
        }
        answer => answer?,
    };
    Ok((answer["protocolVersion"].as_u64().unwrap_or(0), answer))
}

/// MCP servers in the form of version 2, without those the agent cannot reach.
pub(crate) fn mcp_servers(servers: &[Value], session: &Value) -> Vec<Value> {
    servers
        .iter()
        .cloned()
        .map(|mut server| {
            if server["type"].is_null() {
                server["type"] = json!("stdio");
            }
            server
        })
        .filter(|server| {
            let kind = server["type"].as_str().unwrap_or_default();
            !session["mcp"][kind].is_null()
        })
        .collect()
}

/// `configOptions` with the field names of version 1.
pub(crate) fn config_options(result: &Value) -> Value {
    let mut result = result.clone();
    for option in result["configOptions"].as_array_mut().into_iter().flatten() {
        if option["id"].is_null() {
            option["id"] = option["configId"].clone();
        }
    }
    result
}

/// Commands the user can type. Other kinds of commands are called in other ways.
pub(crate) fn commands(result: &Value) -> Value {
    let list: Vec<&Value> = result["availableCommands"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|c| c["type"].is_null() || c["type"] == "command")
        .collect();
    json!({ "sessionUpdate": "available_commands_update", "availableCommands": list })
}

#[derive(Default)]
struct Message {
    text: String,
    /// Blocks that are not text and were passed on.
    others: usize,
    /// Counts the times the agent replaced the text: text that was shown cannot be taken
    /// back, so the new one is another message.
    revision: u32,
}

#[derive(Default)]
struct Terminal {
    call_id: Option<String>,
    text: String,
    /// The start of a character whose other bytes come with the next chunk.
    rest: Vec<u8>,
    /// How much of `text` went on, and whether that part has changed since.
    passed: usize,
    replaced: bool,
    exit: Option<Value>,
    exit_passed: bool,
}

impl Terminal {
    fn push(&mut self, data: &Value) {
        let Some(bytes) = data
            .as_str()
            .and_then(|d| base64::engine::general_purpose::STANDARD.decode(d).ok())
        else {
            return;
        };
        self.rest.extend(bytes);
        loop {
            match std::str::from_utf8(&self.rest) {
                Ok(text) => {
                    self.text.push_str(text);
                    self.rest.clear();
                    return;
                }
                Err(e) => {
                    let good = e.valid_up_to();
                    self.text
                        .push_str(&String::from_utf8_lossy(&self.rest[..good]));
                    match e.error_len() {
                        Some(bad) => {
                            self.text.push(char::REPLACEMENT_CHARACTER);
                            self.rest.drain(..good + bad);
                        }
                        None => {
                            self.rest.drain(..good);
                            return;
                        }
                    }
                }
            }
        }
    }

    /// What the tool call that shows the terminal does not have yet.
    fn news(&mut self) -> Option<Value> {
        let call_id = self.call_id.clone()?;
        let mut meta = json!({});
        if self.replaced {
            meta["terminal_snapshot"] = json!(self.text);
        } else if self.passed < self.text.len() {
            meta["terminal_output_delta"] = json!({ "data": self.text[self.passed..] });
        }
        if let Some(exit) = self.exit.as_ref().filter(|_| !self.exit_passed) {
            meta["terminal_exit"] = json!({ "exit_code": exit["exitCode"] });
        }
        self.passed = self.text.len();
        self.replaced = false;
        self.exit_passed = self.exit.is_some();
        (meta != json!({})).then(
            || json!({ "sessionUpdate": "tool_call_update", "toolCallId": call_id, "_meta": meta }),
        )
    }
}

type Outcome = Result<Value, RpcError>;

/// A prompt whose work has not ended.
struct Prompt {
    /// The agent reported work since the prompt was sent or was already at it.
    active: bool,
    /// User messages reported since, and how the work after them ended.
    messages: HashMap<String, Option<Outcome>>,
    /// The id of the prompt's message, once the agent took it in.
    inserted: Option<String>,
    ended: oneshot::Sender<Outcome>,
}

#[derive(Default)]
pub(crate) struct Adapter {
    /// Updates of other sessions are of children the agent started.
    session: Option<String>,
    messages: HashMap<(bool, String), Message>,
    tools: HashMap<String, Vec<Value>>,
    /// Tool calls of earlier turns: their cards are closed.
    old_tools: HashSet<String>,
    /// What children said about their tool calls, for the questions about them.
    child_tools: HashMap<(String, String), Value>,
    terminals: HashMap<String, Terminal>,
    plans: Vec<(String, Vec<Value>)>,
    working: bool,
    background: bool,
    prompt: Option<Prompt>,
}

impl Adapter {
    pub fn set_session(&mut self, id: &str) {
        self.session = Some(id.to_string());
    }

    /// Work goes on, in the foreground or beside it: the agent is not to be stopped.
    pub fn busy(&self) -> bool {
        self.working || self.background
    }

    /// Before a prompt is sent. The receiver gets what version 1 answers to a prompt.
    pub fn begin(&mut self) -> oneshot::Receiver<Outcome> {
        self.messages.clear();
        self.plans.clear();
        self.old_tools.extend(self.tools.drain().map(|(id, _)| id));
        let (ended, receiver) = oneshot::channel();
        self.prompt = Some(Prompt {
            active: self.working,
            messages: HashMap::new(),
            inserted: None,
            ended,
        });
        receiver
    }

    /// The agent took the prompt in. Its work may have ended before this answer came.
    pub fn inserted(&mut self, answer: &Value) {
        let id = answer["messageId"].as_str().unwrap_or_default().to_string();
        let Some(mut prompt) = self.prompt.take() else {
            return;
        };
        match prompt.messages.remove(&id).flatten() {
            Some(outcome) => {
                let _ = prompt.ended.send(outcome);
            }
            None => {
                prompt.inserted = Some(id);
                self.prompt = Some(prompt);
            }
        }
    }

    pub fn abandon(&mut self) {
        self.prompt = None;
    }

    fn state(&mut self, update: &Value) {
        if let Some(list) = update["background"].as_array() {
            self.background = !list.is_empty();
        }
        match update["state"].as_str() {
            Some("running" | "requires_action") => {
                self.working = true;
                if let Some(prompt) = &mut self.prompt {
                    prompt.active = true;
                }
            }
            Some("idle") => {
                self.working = false;
                // Without work since the prompt it is a repeated report of the state.
                let Some(mut prompt) = self.prompt.take_if(|p| p.active) else {
                    return;
                };
                prompt.active = false;
                let outcome = outcome(update);
                if prompt.inserted.is_some() {
                    let _ = prompt.ended.send(outcome);
                    return;
                }
                for ended in prompt.messages.values_mut().filter(|e| e.is_none()) {
                    *ended = Some(outcome.clone());
                }
                self.prompt = Some(prompt);
            }
            // `unknown` and states to come: not idle, and nothing else is said.
            _ => {}
        }
    }

    /// The updates of version 1 that say what this one does.
    pub fn update(&mut self, params: &Value) -> Vec<Value> {
        let update = &params["update"];
        let kind = update["sessionUpdate"].as_str().unwrap_or_default();
        let from = params["sessionId"].as_str().unwrap_or_default();
        if self.session.as_deref().is_some_and(|own| own != from) {
            if let ("tool_call_update", Some(id)) = (kind, update["toolCallId"].as_str()) {
                let key = (from.to_string(), id.to_string());
                patch(self.child_tools.entry(key).or_insert(json!({})), update);
            }
            return Vec::new();
        }
        match kind {
            "user_message" | "user_message_chunk" => {
                if let (Some(prompt), Some(id)) = (&mut self.prompt, update["messageId"].as_str()) {
                    prompt.messages.entry(id.to_string()).or_default();
                }
                blocks(update)
                    .into_iter()
                    .map(|block| json!({ "sessionUpdate": "user_message_chunk", "content": block }))
                    .collect()
            }
            "agent_message_chunk" | "agent_thought_chunk" => {
                let thought = kind == "agent_thought_chunk";
                let id = update["messageId"].as_str().unwrap_or_default().to_string();
                let message = self.messages.entry((thought, id.clone())).or_default();
                match update["content"]["text"].as_str() {
                    Some(text) => message.text.push_str(text),
                    None => message.others += 1,
                }
                vec![chunk(thought, &id, message.revision, &update["content"])]
            }
            "agent_message" | "agent_thought" => self.message(kind == "agent_thought", update),
            "tool_call_update" => self.tool(update),
            "tool_call_content_chunk" => {
                let Some(id) = update["toolCallId"].as_str() else {
                    return Vec::new();
                };
                let mut content = self.tools.get(id).cloned().unwrap_or_default();
                content.push(update["content"].clone());
                self.tool(&json!({ "toolCallId": id, "content": content }))
            }
            "terminal_update" | "terminal_output_chunk" => self.terminal(update),
            "plan_update" | "plan_removed" => {
                let plan = &update["plan"];
                let id = plan["planId"]
                    .as_str()
                    .or_else(|| update["planId"].as_str())
                    .unwrap_or_default();
                let entries = plan["entries"].as_array().cloned().unwrap_or_default();
                match self.plans.iter_mut().find(|(known, _)| known == id) {
                    Some((_, list)) => *list = entries,
                    None if plan["type"] == "items" => self.plans.push((id.to_string(), entries)),
                    None => return Vec::new(),
                }
                let all: Vec<&Value> = self.plans.iter().flat_map(|(_, list)| list).collect();
                vec![json!({ "sessionUpdate": "plan", "entries": all })]
            }
            "state_update" => {
                self.state(update);
                Vec::new()
            }
            "config_option_update" => vec![config_options(update)],
            "available_commands_update" => vec![commands(update)],
            "usage_update" => vec![update.clone()],
            _ => Vec::new(),
        }
    }

    /// A whole message: its content replaces what chunks brought.
    fn message(&mut self, thought: bool, update: &Value) -> Vec<Value> {
        let Some(content) = update.get("content") else {
            return Vec::new();
        };
        let id = update["messageId"].as_str().unwrap_or_default().to_string();
        let message = self.messages.entry((thought, id.clone())).or_default();
        if content.as_array().is_none_or(Vec::is_empty) {
            // Emptied, usually before it is told anew.
            if !message.text.is_empty() || message.others > 0 {
                *message = Message {
                    revision: message.revision + 1,
                    ..Default::default()
                };
            }
            return Vec::new();
        }
        let blocks = blocks(update);
        let text: String = blocks.iter().filter_map(|b| b["text"].as_str()).collect();
        if !text.starts_with(&message.text) {
            message.revision += 1;
            message.text.clear();
            message.others = 0;
        }
        let mut news = Vec::new();
        let rest = &text[message.text.len()..];
        if !rest.is_empty() {
            let block = json!({ "type": "text", "text": rest });
            news.push(chunk(thought, &id, message.revision, &block));
        }
        let others: Vec<&Value> = blocks.iter().filter(|b| b["text"].is_null()).collect();
        for block in others.iter().skip(message.others) {
            news.push(chunk(thought, &id, message.revision, block));
        }
        message.others = message.others.max(others.len());
        message.text = text;
        news
    }

    fn tool(&mut self, update: &Value) -> Vec<Value> {
        let Some(id) = update["toolCallId"].as_str().map(str::to_string) else {
            return Vec::new();
        };
        if self.old_tools.contains(&id) {
            return Vec::new();
        }
        let mut call = update.clone();
        call["sessionUpdate"] = json!("tool_call_update");
        let known = self.tools.entry(id.clone()).or_default();
        let mut shown = Vec::new();
        if let Some(content) = update.get("content") {
            *known = content.as_array().cloned().unwrap_or_default();
            call["content"] = json!(contents(known));
            for item in known.iter().filter(|item| item["type"] == "terminal") {
                let terminal = item["terminalId"].as_str().unwrap_or_default();
                let terminal = self.terminals.entry(terminal.to_string()).or_default();
                terminal.call_id = Some(id.clone());
                shown.extend(terminal.news());
            }
        }
        let status = match update["status"].as_str() {
            Some("cancelled") => json!("failed"),
            Some("paused") => json!("in_progress"),
            _ => update["status"].clone(),
        };
        call["status"] = status.clone();
        if shown.is_empty() {
            return vec![call];
        }
        // A finished call takes no more output: its status goes last.
        call["status"] = Value::Null;
        shown.insert(0, call);
        shown.push(
            json!({ "sessionUpdate": "tool_call_update", "toolCallId": id, "status": status }),
        );
        shown
    }

    fn terminal(&mut self, update: &Value) -> Vec<Value> {
        let Some(id) = update["terminalId"].as_str() else {
            return Vec::new();
        };
        let terminal = self.terminals.entry(id.to_string()).or_default();
        if update["sessionUpdate"] == "terminal_output_chunk" {
            terminal.push(&update["data"]);
        } else {
            if let Some(output) = update.get("output") {
                let before = std::mem::take(&mut terminal.text);
                terminal.rest.clear();
                terminal.push(&output["data"]);
                let shown = &before[..terminal.passed];
                terminal.replaced |= !terminal.text.starts_with(shown);
            }
            if let Some(exit) = update.get("exitStatus") {
                terminal.exit = Some(exit.clone()).filter(|e| !e.is_null());
                terminal.exit_passed = false;
            }
        }
        let old = terminal
            .call_id
            .as_ref()
            .is_some_and(|call| self.old_tools.contains(call));
        if old {
            return Vec::new();
        }
        terminal.news().into_iter().collect()
    }

    /// The parameters of `session/request_permission` in the form of version 1. A call that
    /// is not one of this session's has no id: it gets no card.
    pub fn permission(&mut self, params: &Value) -> Value {
        let subject = &params["subject"];
        let title = params["title"].as_str().unwrap_or("Action");
        let from = params["sessionId"].as_str().unwrap_or_default();
        let own = self.session.as_deref().is_none_or(|own| own == from);
        let mut call = match subject["type"].as_str() {
            Some("tool_call") => {
                let mut call = subject["toolCall"].clone();
                let id = call["toolCallId"].as_str().unwrap_or_default().to_string();
                if own {
                    if call.get("content").is_some() {
                        let content = call["content"].as_array().cloned().unwrap_or_default();
                        call["content"] = json!(contents(&content));
                    }
                    self.tools.entry(id).or_default();
                } else {
                    let known = self.child_tools.entry((from.to_string(), id)).or_default();
                    patch(known, &call);
                    call = known.clone();
                }
                call
            }
            Some("command") => json!({
                "toolCallId": subject["toolCallId"],
                "kind": "execute",
                "rawInput": { "command": subject["command"], "cwd": subject["cwd"] },
            }),
            _ => json!({ "kind": "other" }),
        };
        if !own {
            call["toolCallId"] = Value::Null;
        }
        if call["title"].is_null() && call["toolCallId"].is_null() {
            call["title"] = json!(title);
        }
        json!({
            "sessionId": params["sessionId"],
            "title": title,
            "toolCall": call,
            "options": params["options"],
        })
    }
}

/// Sends a prompt and waits for the end of the work on it, as version 1 does by itself.
pub(crate) async fn prompt(
    conn: &Connection,
    adapter: &std::sync::Mutex<Adapter>,
    params: Value,
) -> Outcome {
    let ended = crate::lock(adapter).begin();
    match conn.request("session/prompt", params).await {
        Ok(answer) => crate::lock(adapter).inserted(&answer),
        Err(error) => {
            crate::lock(adapter).abandon();
            return match error.code {
                CANCELLED => Ok(json!({ "stopReason": "cancelled" })),
                _ => Err(error),
            };
        }
    }
    let gone = || RpcError {
        code: crate::acp::GONE,
        message: conn.exit_message(),
        data: Value::Null,
    };
    tokio::select! {
        outcome = ended => outcome.unwrap_or_else(|_| Err(gone())),
        _ = conn.closed.cancelled() => Err(gone()),
    }
}

fn outcome(idle: &Value) -> Outcome {
    if idle["stopReason"] != "error" {
        return Ok(json!({ "stopReason": idle["stopReason"] }));
    }
    let error = &idle["error"];
    Err(RpcError {
        code: error["code"].as_i64().unwrap_or(-32603),
        message: error["message"]
            .as_str()
            .unwrap_or("The agent stopped because of an error.")
            .to_string(),
        data: error["data"].clone(),
    })
}

/// The content of a message update, one block or a list.
fn blocks(update: &Value) -> Vec<Value> {
    match &update["content"] {
        Value::Array(list) => list.clone(),
        Value::Null => Vec::new(),
        block => vec![block.clone()],
    }
}

fn chunk(thought: bool, id: &str, revision: u32, content: &Value) -> Value {
    if thought {
        // Without an id: a thought belongs to the message that follows it.
        return json!({ "sessionUpdate": "agent_thought_chunk", "content": content });
    }
    let id = match revision {
        0 => id.to_string(),
        n => format!("{id}#{n}"),
    };
    json!({ "sessionUpdate": "agent_message_chunk", "messageId": id, "content": content })
}

/// Fields that are left out stay as they were.
fn patch(known: &mut Value, update: &Value) {
    if !known.is_object() {
        *known = json!({});
    }
    for (key, value) in update.as_object().into_iter().flatten() {
        known[key] = value.clone();
    }
}

/// Tool call content for the rest of Henia. Terminals go apart, a diff is split by file.
fn contents(items: &[Value]) -> Vec<Value> {
    let mut shown = Vec::new();
    for item in items {
        match item["type"].as_str() {
            Some("content") => shown.push(item.clone()),
            Some("diff") => shown.extend(diffs(item)),
            _ => {}
        }
    }
    shown
}

/// One item per file: `path`, `operation`, and `patch` with its hunks. A moved file is two,
/// the second (`moved_to`) for the path it left.
fn diffs(item: &Value) -> Vec<Value> {
    let text = item["patch"]["text"].as_str().unwrap_or_default();
    let changes = item["changes"].as_array().cloned().unwrap_or_default();
    let mut sections: Vec<String> = Vec::new();
    for line in text.split_inclusive('\n') {
        if line.starts_with("diff --git ") || sections.is_empty() {
            sections.push(String::new());
        }
        if let Some(section) = sections.last_mut() {
            section.push_str(line);
        }
    }
    let mut shown = Vec::new();
    for change in &changes {
        let path = change["path"].as_str().unwrap_or_default();
        let plain = path.replace('\\', "/");
        let section = match (changes.len(), sections.len()) {
            (1, 1) => sections.first(),
            _ => sections.iter().find(|s| {
                let head = s.split("\n@@").next().unwrap_or_default();
                head.lines()
                    .any(|l| l.trim_end_matches('"').ends_with(&plain))
            }),
        };
        let hunks = section
            .and_then(|s| s.find("\n@@ ").map(|at| s[at + 1..].to_string()))
            .unwrap_or_default();
        let operation = &change["operation"];
        shown.push(json!({ "type": "diff", "path": path, "operation": operation, "patch": hunks }));
        if operation == "move" {
            shown.push(
                json!({ "type": "diff", "path": change["oldPath"], "operation": "delete",
                "patch": hunks, "moved_to": path }),
            );
        }
    }
    shown
}

/// The lines a file created by the patch has.
pub(crate) fn added_text(hunks: &str) -> String {
    let mut text = String::new();
    for line in hunks.split_inclusive('\n') {
        if let Some(line) = line.strip_prefix('+') {
            text.push_str(line);
        } else if line.starts_with('\\') && text.ends_with('\n') {
            // "\ No newline at end of file"
            text.pop();
        }
    }
    text
}

/// What the file of a diff item was before the change: `Some(None)` is no file. `None` when
/// it cannot be told from the patch and the file as it is now.
pub(crate) fn text_before(
    item: &Value,
    now: impl Fn(&str) -> Option<String>,
) -> Option<Option<String>> {
    let hunks = item["patch"].as_str()?;
    let path = item["path"].as_str()?;
    match item["operation"].as_str()? {
        "add" | "move" | "copy" => Some(None),
        "delete" => match item["moved_to"].as_str() {
            Some(new) => undo(hunks, &now(new)?).map(Some),
            None if hunks.is_empty() => None,
            None => undo(hunks, "").map(Some),
        },
        "modify" if !hunks.is_empty() => undo(hunks, &now(path)?).map(Some),
        _ => None,
    }
}

/// Applies the hunks backwards. `None` when they do not fit the text.
fn undo(hunks: &str, new: &str) -> Option<String> {
    let new: Vec<&str> = new.split_inclusive('\n').collect();
    let mut old = String::new();
    let mut at = 0;
    let mut lines = hunks.split_inclusive('\n').peekable();
    while let Some(head) = lines.next() {
        // `@@ -1,3 +1,4 @@`: the place in the new file. An empty side names the line before.
        let place = head.strip_prefix("@@ -")?.split_once(" +")?.1;
        let place = place.split(" @@").next()?;
        let (start, count) = place.split_once(',').unwrap_or((place, "1"));
        let (start, count): (usize, usize) = (start.parse().ok()?, count.parse().ok()?);
        let start = if count == 0 {
            start
        } else {
            start.checked_sub(1)?
        };
        old.push_str(&new.get(at..start)?.concat());
        at = start;
        while let Some(line) = lines.next_if(|l| !l.starts_with("@@ ")) {
            // The mark after a line says that the file ends there without a line break.
            let open = lines.next_if(|l| l.starts_with('\\')).is_some();
            let (mark, rest) = line.split_at_checked(1)?;
            let rest = if open {
                rest.trim_end_matches('\n')
            } else {
                rest
            };
            if mark != "-" {
                if *new.get(at)? != rest {
                    return None;
                }
                at += 1;
            }
            if mark != "+" {
                old.push_str(rest);
            }
        }
    }
    old.push_str(&new.get(at..)?.concat());
    Some(old)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn of(session: &str, update: Value) -> Value {
        json!({ "sessionId": session, "update": update })
    }

    fn adapter() -> Adapter {
        let mut adapter = Adapter::default();
        adapter.set_session("s");
        adapter
    }

    fn state(adapter: &mut Adapter, state: &str, reason: Value) {
        let update =
            json!({ "sessionUpdate": "state_update", "state": state, "stopReason": reason });
        assert!(adapter.update(&of("s", update)).is_empty());
    }

    fn user(adapter: &mut Adapter, id: &str) {
        adapter.update(&of(
            "s",
            json!({ "sessionUpdate": "user_message", "messageId": id, "content": [] }),
        ));
    }

    #[test]
    fn a_turn_ends_with_the_work_on_its_own_prompt() {
        // The usual order.
        let mut a = adapter();
        let mut ended = a.begin();
        a.inserted(&json!({ "messageId": "u1" }));
        state(&mut a, "idle", json!("cancelled"));
        assert!(
            ended.try_recv().is_err(),
            "a repeated old state ends nothing"
        );
        state(&mut a, "running", Value::Null);
        user(&mut a, "u1");
        assert!(a.busy());
        state(&mut a, "requires_action", Value::Null);
        state(&mut a, "idle", json!("end_turn"));
        assert_eq!(ended.try_recv().unwrap().unwrap()["stopReason"], "end_turn");
        assert!(!a.busy());

        // The work ended before the answer to the prompt came.
        let mut ended = a.begin();
        state(&mut a, "running", Value::Null);
        user(&mut a, "u2");
        state(&mut a, "idle", json!("end_turn"));
        assert!(ended.try_recv().is_err());
        a.inserted(&json!({ "messageId": "u2" }));
        assert!(ended.try_recv().unwrap().is_ok());

        // Work the agent began by itself ends before it takes the prompt in.
        state(&mut a, "running", Value::Null);
        let mut ended = a.begin();
        state(&mut a, "idle", json!("end_turn"));
        a.inserted(&json!({ "messageId": "u3" }));
        assert!(ended.try_recv().is_err());
        state(&mut a, "running", Value::Null);
        let failed = json!({ "sessionUpdate": "state_update", "state": "idle", "stopReason": "error",
            "error": { "code": -32000, "message": "Sign in" } });
        a.update(&of("s", failed));
        let error = ended.try_recv().unwrap().unwrap_err();
        assert_eq!((error.code, error.message.as_str()), (-32000, "Sign in"));
    }

    #[test]
    fn messages_are_replaced_and_appended() {
        let mut a = adapter();
        let part = |text: &str| json!({ "sessionUpdate": "agent_message_chunk", "messageId": "m", "content": { "type": "text", "text": text } });
        let whole = |content: Value| json!({ "sessionUpdate": "agent_message", "messageId": "m", "content": content });
        let text = |text: &str| json!([{ "type": "text", "text": text }]);
        let shown = |a: &mut Adapter, update: Value| -> Vec<(String, String)> {
            a.update(&of("s", update))
                .iter()
                .map(|u| {
                    (
                        u["messageId"].as_str().unwrap().to_string(),
                        u["content"]["text"].as_str().unwrap().to_string(),
                    )
                })
                .collect()
        };
        let pair = |id: &str, text: &str| vec![(id.to_string(), text.to_string())];
        assert_eq!(shown(&mut a, part("Hel")), pair("m", "Hel"));
        assert_eq!(shown(&mut a, whole(text("Hello"))), pair("m", "lo"));
        assert!(shown(&mut a, whole(text("Hello"))).is_empty());
        assert!(shown(
            &mut a,
            json!({ "sessionUpdate": "agent_message", "messageId": "m" })
        )
        .is_empty());
        assert_eq!(shown(&mut a, whole(text("Bye"))), pair("m#1", "Bye"));
        assert_eq!(shown(&mut a, part("!")), pair("m#1", "!"));
        assert!(shown(&mut a, whole(Value::Null)).is_empty());
        assert_eq!(shown(&mut a, part("New")), pair("m#2", "New"));
    }

    #[test]
    fn terminals_belong_to_the_calls_that_show_them() {
        let mut a = adapter();
        let encode = |bytes: &[u8]| base64::engine::general_purpose::STANDARD.encode(bytes);
        let out = |bytes: &[u8]| json!({ "sessionUpdate": "terminal_output_chunk", "terminalId": "t", "data": encode(bytes) });
        // Output before the call, with a letter cut in two.
        assert!(a.update(&of("s", out(&[b'a', 0xD1]))).is_empty());
        let call = a.update(&of(
            "s",
            json!({ "sessionUpdate": "tool_call_update", "toolCallId": "c", "title": "Run", "status": "completed",
                "content": [{ "type": "terminal", "terminalId": "t" }] }),
        ));
        assert_eq!(call.len(), 3);
        assert_eq!(call[0]["content"], json!([]));
        assert!(call[0]["status"].is_null());
        assert_eq!(call[1]["_meta"]["terminal_output_delta"]["data"], "a");
        assert_eq!(call[2]["status"], "completed");
        let next = a.update(&of("s", out(&[0x8F])));
        assert_eq!(next[0]["_meta"]["terminal_output_delta"]["data"], "я");
        let snapshot = json!({ "sessionUpdate": "terminal_update", "terminalId": "t",
            "output": { "data": encode(b"b") }, "exitStatus": { "exitCode": 3 } });
        let next = a.update(&of("s", snapshot));
        assert_eq!(next[0]["_meta"]["terminal_snapshot"], "b");
        assert_eq!(next[0]["_meta"]["terminal_exit"]["exit_code"], 3);
        // The next turn closes the card.
        let _ended = a.begin();
        assert!(a.update(&of("s", out(b"late"))).is_empty());
    }

    #[test]
    fn child_sessions_are_not_mixed_in_but_may_ask() {
        let mut a = adapter();
        let call = json!({ "sessionUpdate": "tool_call_update", "toolCallId": "c", "title": "Run",
            "kind": "execute", "rawInput": { "command": "ls" } });
        assert!(a.update(&of("child", call)).is_empty());
        let asked = a.permission(&json!({ "sessionId": "child", "title": "Run ls?", "options": [],
            "subject": { "type": "tool_call", "toolCall": { "toolCallId": "c", "status": "pending" } } }));
        assert!(asked["toolCall"]["toolCallId"].is_null());
        assert_eq!(asked["toolCall"]["rawInput"]["command"], "ls");
        assert_eq!(asked["toolCall"]["kind"], "execute");
        let asked = a.permission(
            &json!({ "sessionId": "s", "title": "Run it?", "options": [],
            "subject": { "type": "command", "command": "cargo test", "cwd": "/p" } }),
        );
        assert_eq!(asked["toolCall"]["rawInput"]["cwd"], "/p");
        assert_eq!(asked["toolCall"]["title"], "Run it?");
    }

    #[test]
    fn a_patch_gives_the_file_as_it_was() {
        let old = "one\ntwo\nthree\nfour\n";
        let new = "zero\none\ntwo\n3\nfour";
        let patch = similar::TextDiff::from_lines(old, new)
            .unified_diff()
            .context_radius(1)
            .header("/p/a.txt", "/p/a.txt")
            .to_string();
        let item = json!({ "type": "diff", "changes": [{ "operation": "modify", "path": "/p/a.txt" }],
            "patch": { "format": "git_patch", "text": format!("diff --git /p/a.txt /p/a.txt\n{patch}") } });
        let shown = contents(&[item]);
        let before = |now: &str| text_before(&shown[0], |_| Some(now.to_string()));
        assert_eq!(before(new), Some(Some(old.to_string())));
        assert_eq!(before("something else\n"), None);

        let added = "@@ -0,0 +1,2 @@\n+a\n+b\n\\ No newline at end of file\n";
        assert_eq!(added_text(added), "a\nb");
        let item = |operation: &str, hunks: &str| json!({ "path": "x", "operation": operation, "patch": hunks });
        assert_eq!(text_before(&item("add", added), |_| None), Some(None));
        let gone = "@@ -1,2 +0,0 @@\n-a\n-b\n";
        assert_eq!(
            text_before(&item("delete", gone), |_| None),
            Some(Some("a\nb\n".into()))
        );
        // A binary file: nothing is known, so nothing is claimed.
        assert_eq!(text_before(&item("modify", ""), |_| None), None);
    }
}
