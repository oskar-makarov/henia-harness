//! Henia's own tools called by an external agent through the MCP bridge (`crate::bridge`).
//! A call runs through `run_tool` as if the session's own engine had made it: the same
//! questions, rules, secret handling and scrubbing, and the same card in the feed. The
//! card takes the id of the agent's own report of the call when there is one.

use std::sync::Arc;
use std::time::Duration;

use henia_protocol::{Event, Message, Role, ToolCall, ToolCallKind, ToolResult};
use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;

use super::{blank_message, children_tool, eyes_tool, Session};
use crate::{bridge, lock, new_id, vault};

/// How long a call waits for the agent's report of it, which may come a moment later.
const REPORT_WAIT: Duration = Duration::from_millis(800);

const MORE_DESCRIPTION: &str = "More Henia tools, named in `tool` and left out until needed: the embedded browser, the app being built (screenshot with element outline, act, layout and visual checks, logs), hardware (serial, firmware, camera, MQTT, network devices, simulators), screen control, a delete rehearsal (what removing a folder would take) and where a commit is already deployed. Leave out `arguments` to get the tool's description and parameters first.";

/// Short descriptions: every word goes into the agent's context on every request.
fn description(name: &str) -> &'static str {
    match name {
        "henia_ask_owner" => "Ask the owner a question only they can answer, instead of ending your turn or your own question tool. They may be away and get a notification. wait: true (default) blocks until the answer; if your tool call times out the answer still arrives as a message. wait: false returns at once: go on with other work, the answer comes later as a message.",
        "henia_search_skills" => "Find skills by name or topic. Returns metadata only. Load relevant instructions with henia_load_skill using the returned id.",
        "henia_load_skill" => "Load one enabled skill by its id or name, only when the task needs it or the user selects it.",
        "henia_review_feedback" => "List the user's submitted app feedback for this session, including screenshots and ids. After fixing a note, resolve it by comment_id; resolved:false reopens it. Unsent drafts are private to the user.",
        "henia_app_open" => "Open an app and get a screenshot and element outline. Web: `url`, Tauri/Electron `command` (`runtime`), or DevTools `port`. Android: `package` or .apk `app` on `device` (serial, AVD, or `emulator`). iOS simulator: `bundle_id` or .app `app` on `device`. Desktop: `window`, `process`, or executable `app` with `args`. `flutter`: debug VM service address (`auto` on Android) for the widget tree. `list`: devices, simulators and windows.",
        "henia_app_view" => "Screenshot and element outline of the app opened with henia_app_open, at a window size (1920x1080, 1440x900, 1100x720, phone or WIDTHxHEIGHT), light or dark, optional locale. Size, theme and locale stay for later calls; a native app takes what its platform allows and says so.",
        "henia_app_act" => "Act on the open app, then get a screenshot and the outline: click or tap (selector, or x and y of the last screenshot), type (focused field, never passwords), key, scroll, swipe (direction or x,y to x2,y2), long_press, navigate, wait (for a selector), back, home, reload, launch, stop, logs, or close (stops the app). Web selectors are CSS; native ones are those of the outline lines.",
        "henia_ui_check" => "Check the layout of the open app (or `url`) at window sizes (default 1920x1080 and 1100x720) in light and dark; a native app at its size and theme unless asked. Lists real problems with selector, box and measure: text off-center with its icon, clipping, sideways scroll, no scroll, empty boxes, low contrast measured on the pixels, small or overlapping controls (48dp Android, 44pt iOS, 24px desktop), cut text, broken grids. Only the visible window is checked.",
        "henia_delegate" => "Delegate tasks through Henia, not the CLI's built-in subagents. Each child has its own engine, model and context. The user's settings choose subsessions (in isolated project copies, visible in the sidebar) or subagents by default; omit mode to follow that setting. Returns each child's report and workspace for integration.",
        "henia_sessions" => "Control your children: list, get, send, stop, resume, restart in the same copy, archive, restore, preview deletion or delete. As a child, use action report with text to notify your own parent of a blocker immediately. Delete only at the user's request; unmerged work is protected. Other families stay private.",
        "henia_browser_navigate" => "Open a URL in Henia's embedded browser, on the same page the user sees. Site permission is required. Only the user signs in.",
        "henia_browser_click" => "Click the embedded page by CSS selector or x,y in page pixels. Requires site permission and agent control; blocked in plan mode.",
        "henia_browser_type" => "Type text in the embedded page's focused field, optionally submit with Enter. Never passwords or login codes. Requires site permission and agent control.",
        "henia_browser_screenshot" => "Capture the current embedded page. Requires site permission and agent control.",
        "henia_browser_read_text" => "Read visible text from the embedded page. Requires site permission and agent control.",
        "henia_wait_for" => "Wait without polling until conditions hold: a port, a new line in a log or in a background process of henia_run_with_secrets, a file, a process exit, a URL, a GitHub Actions run or PR checks, a line from a serial port of henia_serial, an MQTT message of henia_mqtt. `all` waits for every one. Over a minute, pass background: true: it returns at once and Henia messages you when it ends.",
        "henia_my_budget" => "What is left for this session: subscription windows used and when they reset, balance or spending, the session's budget and its fallback engines. Use before big work.",
        "henia_merge_queue" => "Henia's merge queue for the branches of isolated copies: list, add (workspace_id, optional target), retry (item_id), resolve (item_id and the whole resolved content of each file). Merges one at a time and runs the project's verify command. Never pushes.",
        "henia_schedule" => "Run a prompt in this session later: once after delay_minutes, every every_minutes, or at local times of a five-field cron. Optional `chain` of fallback engines for limits, `mode` new_session for a fresh session per run. list or cancel this session's tasks. Runs only while the session is idle.",
        "henia_list_secrets" => "Names and purposes of the secrets the user keeps in Henia for this session. Values are never shown: use them through henia_run_with_secrets.",
        "henia_run_with_secrets" => "Run a shell command (PowerShell on Windows) that needs the user's secrets: write {{secret:NAME}} in it (not in single quotes), or list names in `secrets` to get environment variables. Henia fills them in, asks the user when needed and removes the values from the output. Use your own shell for anything else.",
        "henia_serial" => "Serial ports of boards (Arduino, ESP32, STM32, Pico): list (with the board guessed), open at `baud` (or \"auto\"), read new lines, write `text` or `hex` and read the reply, close. One owner per port; the user sees it live in Henia. henia_wait_for waits for a line.",
        "henia_firmware" => "Build and flash with the installed toolchain: detect (with install hints), then `toolchain` arduino-cli, platformio, esptool, esp-idf, probe-rs, openocd or mpremote with an action (boards, build, upload, erase, chip_info, run, copy...). Flashing asks the user once per board. Henia frees the serial port meanwhile.",
        "henia_camera" => "The user's camera: list, or capture a shot or a short burst (`count`, `interval_ms`, `crop` as fractions) of LEDs, a display or a mechanism. The user allows each capture; you get the pictures.",
        "henia_mqtt" => "MQTT: connect to `broker`, subscribe to `topics`, read new messages, list topics seen, publish (asks the user once), disconnect. henia_wait_for waits for a message.",
        "henia_devices" => "Devices on the local network: discover over mDNS (ESPHome, Arduino OTA, web servers, brokers), an http request to a device, or a websocket exchange with one. Local addresses only.",
        "henia_simulator" => "Run firmware without a board: detect, start wokwi (project with wokwi.toml; serial output, pass on `expect_text`, a shot of the circuit), qemu or renode (keep running: output, stop).",
        "henia_visual_baseline" => "Capture key screens of the app opened with henia_app_open as the project's visual baseline: `screens` (routes), else .henia/screens.json, else routes found in the app. Each at `sizes` (default 1920x1080 and 1100x720) and `themes` (light and dark).",
        "henia_visual_compare" => "Capture the baseline screens again and compare pixel by pixel: changed regions per screen (anti-aliasing ignored), a diff image, the elements under each region. Use after a UI change to see what else moved.",
        "henia_app_logs" => "What the app opened with henia_app_open logged: console errors and warnings with stack and source, uncaught exceptions, failed requests (4xx/5xx, CORS, timeouts) and slow ones. Filter by `level`, `kind`, `since` (30s, 5m, last_look) and `url`. No bodies.",
        "henia_computer" => "Experimental screen and input control: screenshot, click, double_click, scroll, type or key. Each action uses Henia's computer permission; enable Computer Use in Settings first.",
        "henia_board_read" => "The project's shared board: files other sessions working now have claimed, and their posts (done, notes, hand-overs). Read before larger changes when other sessions may be at work.",
        "henia_board_post" => "Post to the shared board for the other sessions: `kind` done, note or handover, `text`, `paths` it is about.",
        "henia_board_claim" => "Claim files, folders or globs you are about to change; other sessions are warned when they edit them. Ends with your turn. Returns other sessions' claims on the same files.",
        "henia_board_release" => "Release your claims on the board: `paths`, or all.",
        "henia_footprint" => "What this session left running (dev servers, headless browsers and other processes with their ports) and its temporary files. action stop ends `pids`, or everything. Check before you finish a task that started something.",
        "henia_rehearse_delete" => "Before deleting a folder: files and megabytes that would go, what git cannot restore, and junctions or symlinks leading out of it. Deletes nothing.",
        "henia_promises" => "The project's standing requirements (promises), kept across sessions. add: when the owner states a rule that must always hold, not a one-off task; `check` says how to verify it. list: all with status; a passed mark goes stale after new commits. check: record a verification you actually did, with `evidence`. Before a release check every promise.",
        "henia_where_is_my_change" => "Which commits each deployment target of the project already has. status (default; `commits` asks about particular ones), set a target (`name` with `command`, `url`, `builtin` or none), mark what it got after a deployment, remove.",
        _ => "",
    }
}

impl Session {
    /// The tools as MCP lists them, with the argument schemas of Henia's own tools.
    /// The tools an agent gets listed: those most sessions use, and `henia_more_tools` for
    /// the others.
    pub(crate) fn bridge_tools(&self) -> Vec<Value> {
        let mut tools: Vec<Value> = self
            .bridge_tools_all()
            .into_iter()
            .filter(|t| {
                t["name"]
                    .as_str()
                    .is_some_and(|n| !bridge::UNLISTED.contains(&n))
            })
            .collect();
        tools.push(json!({
            "name": bridge::MORE,
            "description": MORE_DESCRIPTION,
            "inputSchema": { "type": "object", "properties": {
                "tool": { "type": "string", "enum": bridge::UNLISTED },
                "arguments": { "type": "object", "description": "The tool's arguments. Leave out to get its description and parameters first." }
            }, "required": ["tool"] },
        }));
        tools
    }

    /// What `henia_more_tools` answers without arguments: the tool's description and
    /// parameters. The agent's own report of the call needs no card.
    pub(crate) fn bridge_describe(&self, tool: &str) -> String {
        if let Some(id) = self.claim_bridge_call(bridge::DESCRIBE, &json!({ "tool": tool })) {
            self.bridge_call_done(&id);
        }
        self.bridge_tools_all()
            .into_iter()
            .find(|t| t["name"] == tool)
            .map(|t| serde_json::to_string(&t).unwrap_or_default())
            .unwrap_or_default()
    }

    /// Every tool of the bridge with its parameters.
    pub(crate) fn bridge_tools_all(&self) -> Vec<Value> {
        let mut schemas: Vec<(String, Value)> = eyes_tool::defs()
            .into_iter()
            .chain(super::hardware_tool::defs())
            .chain(super::browser_tool::defs())
            .map(|d| (d.name, d.parameters))
            .collect();
        for def in super::quality_side::defs()
            .into_iter()
            .chain(super::hygiene_side::defs())
            .chain(super::promises_side::defs())
        {
            schemas.push((def.name, def.parameters));
        }
        for def in [
            crate::skills::search_def(),
            crate::skills::load_def(),
            self.delegate_def(),
            children_tool::definition(),
            crate::computer::def(),
            crate::wait::def(),
            crate::questions::def(),
            crate::budget::tool_def(),
            crate::merge_queue::tool_def(),
            self.schedule_def(),
            vault::list_def(),
        ] {
            schemas.push((def.name, def.parameters));
        }
        if let Some(shell) = self.shared.tools.get("shell") {
            schemas.push(("shell".into(), shell.parameters()));
        }
        bridge::TOOLS
            .iter()
            .filter_map(|(name, inner)| {
                let schema = schemas.iter().find(|(n, _)| n == inner)?.1.clone();
                Some(json!({
                    "name": name,
                    "description": description(name),
                    "inputSchema": schema,
                }))
            })
            .collect()
    }

    /// Runs one call of the agent's. `stop` ends it early: the agent cancelled it or hung up.
    pub(crate) async fn bridge_call(
        self: &Arc<Self>,
        name: &str,
        args: Value,
        stop: CancellationToken,
    ) -> (ToolResult, bool) {
        let failed = |text: &str| {
            (
                ToolResult::Text {
                    text: text.to_string(),
                },
                true,
            )
        };
        let inner = if let Some(tool) = name.strip_prefix("memory/") {
            let full = crate::mcp::full_name(crate::memory::SERVER_ID, tool);
            self.shared
                .mcp
                .find(&full)
                .filter(|(server, _)| server == crate::memory::SERVER_ID)
                .map(|_| full)
        } else {
            bridge::inner(name).map(str::to_string)
        };
        let Some(inner) = inner else {
            return failed("Henia has no such tool.");
        };
        // Henia's shell only for what the agent's own shell cannot do.
        if inner == "shell" {
            let named = args["secrets"].as_array().is_some_and(|s| !s.is_empty());
            let command = args["command"].as_str().unwrap_or_default();
            if !named && vault::references(command).is_empty() {
                return failed(
                    "This command uses no secret. Give {{secret:NAME}} in it or names in \
                     `secrets`; run other commands with your own shell.",
                );
            }
        }
        let _one_at_a_time = self.bridge_lock.lock().await;
        if stop.is_cancelled() {
            return failed("Cancelled by the agent.");
        }
        let call_id = self
            .agent_report(&inner, &args)
            .await
            .unwrap_or_else(new_id);
        let call = ToolCall {
            id: call_id.clone(),
            name: inner.to_string(),
            arguments: args.to_string(),
        };
        if let Err(error) = self.show_bridge_call(&call) {
            return failed(&error);
        }
        // A persistent child may outlive this call. Keep parent controls available while
        // it runs instead of holding the bridge lock until all children finish. The owner
        // may take hours to answer, so the other tools stay available too.
        if inner == "delegate" || inner == crate::questions::NAME {
            drop(_one_at_a_time);
        }
        // Stopping the turn stops the call, and so does the agent's cancel.
        let cancel = CancellationToken::new();
        let turn = lock(&self.data).cancel.clone().unwrap_or_default();
        let watcher = tokio::spawn({
            let cancel = cancel.clone();
            let stop = stop.clone();
            async move {
                tokio::select! {
                    _ = turn.cancelled() => {}
                    _ = stop.cancelled() => {}
                }
                cancel.cancel();
            }
        });
        let (result, is_error) = self.run_tool(&call, &cancel).await;
        watcher.abort();
        self.withdraw_tool_permission(&call_id);
        let result = self.scrub_result(result);
        let kind = self.tool_kind(&inner);
        lock(&self.data).stats.tool(kind, is_error);
        self.bridge_call_done(&call_id);
        self.emit(Event::ToolCallFinished {
            call_id: call_id.clone(),
            result: result.clone(),
            is_error,
        });
        let stored = self.append(Message {
            role: Role::Tool,
            tool_call_id: Some(call_id),
            tool_result: Some(result.clone()),
            is_error,
            ..blank_message(new_id())
        });
        if let Err(error) = stored {
            self.emit(Event::Error { message: error });
        }
        (result, is_error)
    }

    /// A cancelled nested tool drops its permission future before it can clean up.
    /// Withdraw only that tool's question; never answer or clear another request.
    fn withdraw_tool_permission(&self, call_id: &str) {
        let info = {
            let mut data = lock(&self.data);
            if !data
                .pending
                .as_ref()
                .is_some_and(|(r, _)| r.call_id == call_id)
            {
                return;
            }
            data.pending = None;
            if data.info.state != henia_protocol::SessionState::WaitingForUser {
                return;
            }
            data.info.state = if data.cancel.is_some() {
                henia_protocol::SessionState::Running
            } else {
                henia_protocol::SessionState::Idle
            };
            data.info.updated_at = crate::now_ms();
            let _ = self.shared.store.save_session(&data.info, &data.plan);
            data.info.clone()
        };
        self.emit(Event::SessionUpdated { session: info });
        self.shared.summary_changed(&self.id);
    }

    /// The id of the agent's report of this call, waiting a moment for it to come.
    async fn agent_report(&self, inner: &str, args: &Value) -> Option<String> {
        let deadline = tokio::time::Instant::now() + REPORT_WAIT;
        loop {
            if let Some(id) = self.claim_bridge_call(inner, args) {
                return Some(id);
            }
            // Outside a turn no report comes.
            if lock(&self.data).cancel.is_none() || tokio::time::Instant::now() >= deadline {
                return None;
            }
            tokio::time::sleep(Duration::from_millis(40)).await;
        }
    }

    /// The card of a call as Henia's own engine shows it: the call stored and started.
    pub(super) fn show_bridge_call(&self, call: &ToolCall) -> Result<(), String> {
        self.finish_agent_message()?;
        let message = Message {
            role: Role::Assistant,
            tool_calls: vec![call.clone()],
            ..blank_message(new_id())
        };
        let message_id = message.id.clone();
        self.append(message)?;
        self.emit(Event::ToolCallStarted {
            message_id,
            call_id: call.id.clone(),
            name: call.name.clone(),
            arguments: call.arguments.clone(),
            title: None,
            kind: (call.name == "shell").then_some(ToolCallKind::Execute),
        });
        Ok(())
    }
}
