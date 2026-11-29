//! The agent's eyes and hands for boards, microcontrollers and mechanisms: `serial`,
//! `firmware`, `camera`, `mqtt`, `devices` and `simulator`. Reading is free; anything
//! that reaches the hardware (writing to a port, flashing, publishing, an HTTP request
//! that is not a GET, starting a simulator) asks the user the first time in a session,
//! even with full access, and a camera shot asks each time unless the user allowed the
//! camera for the session. Plan mode only reads.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use base64::Engine;
use henia_protocol::{
    LineEnding, Message, PermissionDecision, PermissionKind, PermissionMode, PermissionRequest,
    Role, SerialDir, SerialLine, SimulatorKind, SimulatorRun, SimulatorState, ToolCall, ToolResult,
};
use henia_provider::{ChatMessage, ToolDef};
use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;

use super::{parse_arguments, vault_side, Session, STOPPED};
use crate::toolchains::{self, Tool};
use crate::tools::ToolCtx;
use crate::{camera, hardware, lock, mdns, mqtt, new_id, now_ms, serial};

pub(super) const NAMES: [&str; 6] = [
    "serial",
    "firmware",
    "camera",
    "mqtt",
    "devices",
    "simulator",
];

/// Lines of a port given back at most, the newest.
const MAX_LINES: usize = 300;
/// How long a read or a reply may be collected.
const MAX_LISTEN_MS: u64 = 30_000;
/// Camera results whose shots go to the model as pictures: the latest ones.
const IMAGE_RESULTS: usize = 2;

pub(super) fn defs() -> Vec<ToolDef> {
    let def = |name: &str, description: &str, parameters: Value| ToolDef {
        name: name.into(),
        description: description.into(),
        parameters,
    };
    vec![
        def(
            NAMES[0],
            "Serial ports of boards (Arduino, ESP32, STM32, Pico...). list: ports with the board guessed from USB ids. open: a port at `baud` (a number, or \"auto\" to find it while the board prints). read: lines since your last read (or wait `listen_ms` for more). write: send `text` with a line `ending` (lf by default) or `hex` bytes, then read the reply for `listen_ms`. close. The user sees the port live in the Serial tab; wait_for has a serial condition for a line to appear.",
            json!({ "type": "object", "properties": {
                "action": { "type": "string", "enum": ["list", "open", "read", "write", "close"] },
                "port": { "type": "string" },
                "baud": { "type": ["integer", "string"] },
                "text": { "type": "string" },
                "hex": { "type": "string", "description": "write: bytes as hex, 48 65 0A" },
                "ending": { "type": "string", "enum": ["none", "lf", "cr", "crlf"] },
                "listen_ms": { "type": "integer", "description": "read, write: how long to collect lines, up to 30000" }
            }, "required": ["action"] }),
        ),
        def(
            NAMES[1],
            "Build and flash firmware with the toolchain installed. detect: which are installed, with how to install the others. Then `toolchain` with an action: arduino-cli (boards, build, upload with `fqbn` and `path` of the sketch, install_core), platformio (boards, build, upload; `path` of the project, `env`), esptool (chip_info, upload of `path` at `address`, erase), esp-idf (build, upload, set_target `chip`), probe-rs (boards, upload of an ELF to `chip`), openocd (upload with `config` files), mpremote for MicroPython (boards, list_files, run, exec `code`, copy `path` to the board, reset). Henia lets go of the serial port while a tool uses it.",
            json!({ "type": "object", "properties": {
                "action": { "type": "string" },
                "toolchain": { "type": "string", "enum": ["arduino-cli", "platformio", "esptool", "esp-idf", "probe-rs", "openocd", "mpremote"] },
                "port": { "type": "string" },
                "fqbn": { "type": "string" },
                "path": { "type": "string" },
                "env": { "type": "string" },
                "chip": { "type": "string" },
                "address": { "type": "string" },
                "config": { "type": "array", "items": { "type": "string" } },
                "code": { "type": "string" },
                "target": { "type": "string", "description": "copy: the file name on the board" },
                "core": { "type": "string", "description": "install_core: arduino:avr, esp32:esp32..." }
            }, "required": ["action"] }),
        ),
        def(
            NAMES[2],
            "The camera, to see the real thing: LEDs, a small display, a moving mechanism. list: the cameras (a webcam, or a phone used as one). capture: a shot from `camera` (0 by default), or a short burst (`count` up to 8, `interval_ms` apart), with an optional `crop` {x, y, width, height} as fractions of the frame. The user allows each capture; you get the pictures.",
            json!({ "type": "object", "properties": {
                "action": { "type": "string", "enum": ["list", "capture"] },
                "camera": { "type": "integer" },
                "count": { "type": "integer" },
                "interval_ms": { "type": "integer" },
                "crop": { "type": "object", "properties": {
                    "x": { "type": "number" }, "y": { "type": "number" },
                    "width": { "type": "number" }, "height": { "type": "number" }
                } }
            }, "required": ["action"] }),
        ),
        def(
            NAMES[3],
            "MQTT for devices on the network. connect to `broker` (host:port, 1883 by default; `username`, `password`), subscribe to `topics` (+ and # work), read the messages since your last read (`listen_ms` to wait for more), topics seen, publish `payload` to `topic` (`retain`), disconnect. Numbers in payloads chart in the card. wait_for has an mqtt condition.",
            json!({ "type": "object", "properties": {
                "action": { "type": "string", "enum": ["connect", "subscribe", "read", "topics", "publish", "disconnect"] },
                "broker": { "type": "string" },
                "username": { "type": "string" },
                "password": { "type": "string" },
                "topics": { "type": "array", "items": { "type": "string" } },
                "topic": { "type": "string" },
                "payload": { "type": "string" },
                "retain": { "type": "boolean" },
                "listen_ms": { "type": "integer" }
            }, "required": ["action"] }),
        ),
        def(
            NAMES[4],
            "Devices on the local network. discover: what announces itself over mDNS for `seconds` (ESPHome, Arduino network upload, web servers, MQTT brokers; or the `services` given, like _http._tcp). http: a request to a device's `url` (local addresses only; `method`, `body`). websocket: connect to a device's ws:// `url`, send `message` if given and collect what comes for `seconds`.",
            json!({ "type": "object", "properties": {
                "action": { "type": "string", "enum": ["discover", "http", "websocket"] },
                "services": { "type": "array", "items": { "type": "string" } },
                "seconds": { "type": "integer" },
                "url": { "type": "string" },
                "method": { "type": "string" },
                "body": { "type": "string" },
                "message": { "type": "string" }
            }, "required": ["action"] }),
        ),
        def(
            NAMES[5],
            "Test firmware without a board. detect: which simulators are installed. start: wokwi (the project folder with wokwi.toml and diagram.json in `path`; runs `timeout_seconds`, 10 by default, `expect_text` to pass, a shot of the circuit with `screenshot_part`), qemu (`path` of the firmware, `machine` like esp32 or lm3s6965evb, `arch` arm, xtensa or riscv32) or renode (`path` of a .resc script). QEMU and Renode keep running: output (`process_id`) reads their serial console, stop ends them.",
            json!({ "type": "object", "properties": {
                "action": { "type": "string", "enum": ["detect", "start", "output", "stop"] },
                "simulator": { "type": "string", "enum": ["wokwi", "qemu", "renode"] },
                "path": { "type": "string" },
                "machine": { "type": "string" },
                "arch": { "type": "string" },
                "timeout_seconds": { "type": "integer" },
                "expect_text": { "type": "string" },
                "screenshot_part": { "type": "string" },
                "process_id": { "type": "integer" }
            }, "required": ["action"] }),
        ),
    ]
}

fn read_offsets() -> &'static Mutex<HashMap<(String, String), u64>> {
    static OFFSETS: OnceLock<Mutex<HashMap<(String, String), u64>>> = OnceLock::new();
    OFFSETS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn text<'a>(args: &'a Value, key: &str) -> Option<&'a str> {
    args[key].as_str().map(str::trim).filter(|s| !s.is_empty())
}

fn listen(args: &Value, default: u64) -> Duration {
    Duration::from_millis(
        args["listen_ms"]
            .as_u64()
            .unwrap_or(default)
            .min(MAX_LISTEN_MS),
    )
}

fn ending(args: &Value) -> Result<LineEnding, String> {
    Ok(match text(args, "ending").unwrap_or("lf") {
        "none" => LineEnding::None,
        "lf" => LineEnding::Lf,
        "cr" => LineEnding::Cr,
        "crlf" => LineEnding::CrLf,
        other => {
            return Err(format!(
                "`{other}` is not a line ending: none, lf, cr or crlf."
            ))
        }
    })
}

/// Sleeps unless the turn is stopped.
async fn pause(time: Duration, cancel: &CancellationToken) -> Result<(), String> {
    tokio::select! {
        _ = tokio::time::sleep(time) => Ok(()),
        _ = cancel.cancelled() => Err(STOPPED.into()),
    }
}

/// Only addresses on this computer or the local network: devices, not the internet. The
/// address checked is the one connected to, so a name cannot change in between. `true`
/// with it when it is this computer or a link-local address (a service of this machine,
/// a cloud metadata address): the user allows those first.
/// The address to judge: the IPv4 one inside an IPv4-mapped (`::ffff:a.b.c.d`),
/// IPv4-compatible (`::a.b.c.d`) or NAT64 (`64:ff9b::/96`) address. `None` for other NAT64
/// layouts (`64:ff9b::/32`), which lead to an unknown IPv4 host. The web check refuses all
/// of these as not public; here "not public" would mean "local, no question".
fn judged(ip: std::net::IpAddr) -> Option<std::net::IpAddr> {
    let std::net::IpAddr::V6(v6) = ip else {
        return Some(ip);
    };
    let s = v6.segments();
    let [.., a, b, c, d] = v6.octets();
    let inside = std::net::IpAddr::V4(std::net::Ipv4Addr::new(a, b, c, d));
    if let Some(v4) = v6.to_ipv4_mapped() {
        return Some(std::net::IpAddr::V4(v4));
    }
    if s[0] == 0x64 && s[1] == 0xff9b {
        return (s[2..6] == [0; 4]).then_some(inside);
    }
    if s[..6] == [0; 6] && !v6.is_loopback() && !v6.is_unspecified() {
        return Some(inside);
    }
    Some(ip)
}

async fn local_only(url: &reqwest::Url) -> Result<(std::net::SocketAddr, bool), String> {
    let host = url
        .host_str()
        .ok_or("The address has no host.")?
        .to_string();
    let port = url.port_or_known_default().unwrap_or(80);
    let lookup = host
        .trim_start_matches('[')
        .trim_end_matches(']')
        .to_string();
    let addresses: Vec<std::net::SocketAddr> = tokio::net::lookup_host((lookup.as_str(), port))
        .await
        .map_err(|e| format!("Cannot find {host}: {e}"))?
        .collect();
    if addresses.is_empty()
        || addresses
            .iter()
            .any(|a| judged(a.ip()).is_none_or(crate::web::is_public))
    {
        return Err(format!(
            "{host} is on the internet, not the local network: use web_fetch for web pages."
        ));
    }
    let address = addresses[0];
    // An IPv4 address written as IPv6 (`::ffff:127.0.0.1`, NAT64) is checked as the IPv4 one.
    let ip = judged(address.ip()).unwrap_or(address.ip());
    let special = match ip {
        std::net::IpAddr::V4(ip) => ip.is_loopback() || ip.is_link_local() || ip.is_unspecified(),
        std::net::IpAddr::V6(ip) => {
            ip.is_loopback() || ip.is_unspecified() || (ip.segments()[0] & 0xffc0) == 0xfe80
        }
    };
    Ok((address, special))
}

impl Session {
    pub(super) async fn run_hardware(
        self: &Arc<Self>,
        call: &ToolCall,
        cancel: &CancellationToken,
    ) -> (ToolResult, bool) {
        let args = match parse_arguments(&call.arguments) {
            Ok(args) => args,
            Err(e) => {
                return (
                    ToolResult::Text {
                        text: format!("The arguments are not valid JSON ({e})."),
                    },
                    true,
                )
            }
        };
        let outcome = tokio::select! {
            outcome = self.hardware_action(call, &args, cancel) => outcome,
            _ = cancel.cancelled() => Err(STOPPED.into()),
        };
        match outcome {
            Ok(result) => {
                let failed = matches!(&result, ToolResult::Command { exit_code, .. } if *exit_code != Some(0))
                    || matches!(
                        &result,
                        ToolResult::Simulator {
                            state: SimulatorState::Failed,
                            ..
                        }
                    );
                (result, failed)
            }
            Err(text) => (ToolResult::Text { text }, true),
        }
    }

    /// Asks before something reaches the hardware. `key` is what "allow for this session"
    /// remembers; `None` asks every time. Full access does not skip it: flashing and
    /// moving things are the user's to allow.
    async fn allow_hardware(
        &self,
        call: &ToolCall,
        key: &str,
        what: String,
        writes: bool,
    ) -> Result<(), String> {
        if writes && self.info().permission_mode == PermissionMode::Plan {
            return Err(
                "The session is in plan mode (read only): nothing is sent to the hardware.".into(),
            );
        }
        if hardware::is_allowed(&self.id, key) {
            return Ok(());
        }
        let request = PermissionRequest {
            request_id: new_id(),
            call_id: call.id.clone(),
            tool: call.name.clone(),
            kind: PermissionKind::Hardware,
            command: Some(what),
            path: None,
            paths: Vec::new(),
            paths_incomplete: false,
            can_always: true,
            title: None,
            scope: None,
            secret: None,
        };
        match self.ask_user(request).await {
            Some(PermissionDecision::AllowOnce) => Ok(()),
            Some(PermissionDecision::AllowAlways { .. }) => {
                hardware::allow(&self.id, key);
                Ok(())
            }
            _ => Err("The user did not allow it.".into()),
        }
    }

    async fn hardware_action(
        self: &Arc<Self>,
        call: &ToolCall,
        args: &Value,
        cancel: &CancellationToken,
    ) -> Result<ToolResult, String> {
        let action = text(args, "action").ok_or("Give `action`.")?;
        match call.name.as_str() {
            "serial" => self.serial_action(call, action, args, cancel).await,
            "firmware" => self.firmware_action(call, action, args, cancel).await,
            "camera" => self.camera_action(call, action, args).await,
            "mqtt" => self.mqtt_action(call, action, args, cancel).await,
            "devices" => self.devices_action(call, action, args).await,
            _ => self.simulator_action(call, action, args, cancel).await,
        }
    }

    // ---- serial ----

    fn my_port(&self, args: &Value) -> Result<Arc<serial::Port>, String> {
        let name = text(args, "port").ok_or("Give `port`.")?;
        let port =
            serial::get(name).ok_or_else(|| format!("{name} is not open: open it first."))?;
        if port.owner.as_deref() != Some(self.id.as_str()) {
            return Err(format!(
                "{name} is open in {}: one owner at a time. Ask the user to close it there.",
                if port.owner.is_some() {
                    "another session"
                } else {
                    "the serial monitor"
                }
            ));
        }
        Ok(port)
    }

    /// The lines since this session last read the port, the newest `MAX_LINES`.
    fn take_lines(&self, port: &serial::Port) -> (Vec<SerialLine>, Option<String>) {
        let key = (self.id.clone(), port.name.clone());
        let offset = lock(read_offsets()).get(&key).copied().unwrap_or(0);
        let mut lines = port.since(offset);
        lock(read_offsets()).insert(key, port.total());
        let mut note = None;
        if lines.len() > MAX_LINES {
            note = Some(format!("{} older lines left out.", lines.len() - MAX_LINES));
            lines.drain(..lines.len() - MAX_LINES);
        }
        (lines, note)
    }

    async fn serial_action(
        self: &Arc<Self>,
        call: &ToolCall,
        action: &str,
        args: &Value,
        cancel: &CancellationToken,
    ) -> Result<ToolResult, String> {
        match action {
            "list" => {
                let ports = serial::list();
                if ports.is_empty() {
                    return Ok(ToolResult::Text {
                        text: "No serial ports. Plug the board in with a data USB cable (some cables only charge). A CH340 or CP210x board on Windows may need its driver.".into(),
                    });
                }
                let lines: Vec<String> = ports
                    .iter()
                    .map(|p| {
                        let mut line = p.name.clone();
                        if let (Some(vid), Some(pid)) = (p.vid, p.pid) {
                            line.push_str(&format!(" USB {vid:04X}:{pid:04X}"));
                        } else {
                            line.push_str(&format!(" ({:?})", p.kind).to_lowercase());
                        }
                        if let Some(board) = &p.board {
                            line.push_str(&format!(", {board}"));
                        } else if let Some(product) = p.product.as_ref().or(p.manufacturer.as_ref())
                        {
                            line.push_str(&format!(", {product}"));
                        }
                        if let Some(baud) = p.baud {
                            line.push_str(&format!(", open at {baud} baud"));
                        }
                        line
                    })
                    .collect();
                Ok(ToolResult::Text {
                    text: format!(
                        "{}\n\nPorts that are not USB (Bluetooth links, built-in ports) are rarely a board.",
                        lines.join("\n")
                    ),
                })
            }
            "open" => {
                let name = text(args, "port").ok_or("Give `port`.")?.to_string();
                let auto = matches!(&args["baud"], Value::String(s) if s.trim() == "auto");
                let (baud, note) = if auto {
                    let found = tokio::task::spawn_blocking({
                        let name = name.clone();
                        move || serial::detect_baud(&name, Duration::from_millis(1200))
                    })
                    .await
                    .map_err(|e| e.to_string())??;
                    (found.0, Some(format!("Found the speed: {} baud.", found.0)))
                } else {
                    let baud = match &args["baud"] {
                        Value::Number(n) => n.as_u64().unwrap_or(0) as u32,
                        Value::String(s) => s
                            .trim()
                            .parse()
                            .map_err(|_| format!("`{s}` is not a speed."))?,
                        _ => 115_200,
                    };
                    (baud, None)
                };
                let port = serial::open(&name, baud, Some(&self.id))?;
                lock(read_offsets()).insert((self.id.clone(), name.clone()), 0);
                // What the board says right after it is opened (an Arduino resets).
                pause(Duration::from_millis(1200), cancel).await?;
                let (lines, more) = self.take_lines(&port);
                Ok(ToolResult::Serial {
                    port: name.clone(),
                    baud,
                    lines,
                    note: Some(
                        [
                            Some(format!("Opened {} at {baud} baud.", serial::label(&name))),
                            note,
                            more,
                        ]
                        .into_iter()
                        .flatten()
                        .collect::<Vec<_>>()
                        .join(" "),
                    ),
                })
            }
            "read" => {
                let port = self.my_port(args)?;
                pause(listen(args, 0), cancel).await?;
                let (lines, note) = self.take_lines(&port);
                Ok(ToolResult::Serial {
                    port: port.name.clone(),
                    baud: port.baud,
                    lines,
                    note,
                })
            }
            "write" => {
                let port = self.my_port(args)?;
                let (data, shown) = match (text(args, "hex"), args["text"].as_str()) {
                    (Some(hex), _) => (
                        serial::encode(hex, LineEnding::None, true)?,
                        format!("bytes {hex}"),
                    ),
                    (None, Some(text)) => (
                        serial::encode(text, ending(args)?, false)?,
                        format!("\"{text}\""),
                    ),
                    _ => return Err("Give `text` or `hex`.".into()),
                };
                self.allow_hardware(
                    call,
                    &format!("serial-write:{}", port.name),
                    format!("Send to {}: {shown}", serial::label(&port.name)),
                    true,
                )
                .await?;
                // What came since the last read comes back too, before the sent line: a
                // crash printed meanwhile is not lost.
                port.write(&data)?;
                pause(listen(args, 1000), cancel).await?;
                let (lines, note) = self.take_lines(&port);
                Ok(ToolResult::Serial {
                    port: port.name.clone(),
                    baud: port.baud,
                    lines,
                    note,
                })
            }
            "close" => {
                let port = self.my_port(args)?;
                serial::close(&port.name);
                Ok(ToolResult::Text {
                    text: format!("Closed {}.", port.name),
                })
            }
            other => Err(format!(
                "`{other}` is not a serial action: list, open, read, write or close."
            )),
        }
    }

    // ---- firmware ----

    /// Runs one command through Henia's shell, as a normal command block. `asked` when the
    /// user already allowed it (flashing): no second question.
    async fn run_step(
        self: &Arc<Self>,
        call: &ToolCall,
        command: &str,
        asked: bool,
        cancel: &CancellationToken,
    ) -> Result<(String, Option<i32>, bool, bool), String> {
        let shell_args = json!({ "command": command, "timeout_seconds": 1200 });
        let (result, _) = if asked {
            let shell = self
                .shared
                .tools
                .get("shell")
                .ok_or("The shell is not available.")?;
            let ctx = ToolCtx {
                root: PathBuf::from(self.info().project_path),
                call_id: call.id.clone(),
                cancel: cancel.clone(),
                env: Vec::new(),
                scrub: vault_side::scrubber(self),
                session_id: self.id.clone(),
                emit: {
                    let session = self.clone();
                    Arc::new(move |event| session.emit(event))
                },
            };
            match shell.call(&ctx, shell_args).await {
                Ok(result) => (result, false),
                Err(error) => return Err(error),
            }
        } else {
            let shell_call = ToolCall {
                id: call.id.clone(),
                name: "shell".into(),
                arguments: shell_args.to_string(),
            };
            Box::pin(self.run_tool(&shell_call, cancel)).await
        };
        match result {
            ToolResult::Command {
                output,
                exit_code,
                timed_out,
                truncated,
            } => Ok((output, exit_code, timed_out, truncated)),
            ToolResult::Text { text } => Err(text),
            other => Err(super::tool_result_text(&other)),
        }
    }

    async fn firmware_action(
        self: &Arc<Self>,
        call: &ToolCall,
        action: &str,
        args: &Value,
        cancel: &CancellationToken,
    ) -> Result<ToolResult, String> {
        if action == "detect" {
            let found: Vec<_> = toolchains::ALL
                .iter()
                .map(|t| toolchains::find(*t))
                .collect();
            return Ok(ToolResult::Text {
                text: toolchains::report(&found),
            });
        }
        let tool =
            Tool::parse(text(args, "toolchain").ok_or("Give `toolchain`, or call detect first.")?)?;
        if matches!(tool, Tool::Wokwi | Tool::Qemu | Tool::Renode) {
            return Err("Simulators run with the simulator tool.".into());
        }
        let found = toolchains::find(tool);
        let exe = found.path.clone().ok_or_else(|| {
            found.note.clone().unwrap_or_else(|| {
                format!("{} is not installed. {}", tool.name(), tool.install_hint())
            })
        })?;
        let string = |key: &str| text(args, key).map(str::to_string);
        let request = toolchains::Request {
            action: action.to_string(),
            port: string("port"),
            fqbn: string("fqbn"),
            path: string("path"),
            env: string("env"),
            chip: string("chip"),
            address: string("address"),
            config: args["config"]
                .as_array()
                .map(|a| {
                    a.iter()
                        .filter_map(|v| v.as_str().map(str::to_string))
                        .collect()
                })
                .unwrap_or_default(),
            code: args["code"].as_str().map(str::to_string),
            target: string("target"),
            core: string("core"),
        };
        let steps = toolchains::steps(tool, &exe, &request)?;
        let touches = steps.iter().any(|s| s.touches_board);
        if touches {
            let board = match request.port.as_deref() {
                Some(port) => serial::board_key(port),
                None => format!(
                    "probe:{}{}",
                    request.chip.clone().unwrap_or_default(),
                    request.config.join(",")
                ),
            };
            let target = match request.port.as_deref() {
                Some(port) => serial::label(port),
                None => request
                    .chip
                    .clone()
                    .unwrap_or_else(|| "the board on the probe".into()),
            };
            let what = match action {
                "erase" => format!("Erase the whole flash of {target}"),
                "run" | "exec" | "reset" => format!("Run code on {target} with {}", tool.name()),
                "copy" => format!("Copy files to {target} with {}", tool.name()),
                _ => format!("Flash {target} with {}", tool.name()),
            };
            // The exact commands: this answer runs them without another question.
            let commands: Vec<&str> = steps.iter().map(|s| s.command.as_str()).collect();
            let what = format!("{what}:\n{}", commands.join("\n"));
            self.allow_hardware(call, &format!("flash:{board}"), what, true)
                .await?;
        }
        // The tool needs the port to itself: Henia lets go of it and takes it back after.
        let mut released = Vec::new();
        for port in steps.iter().filter_map(|s| s.port.as_deref()) {
            if let Some(open) = serial::get(port) {
                if open.owner.is_some() && open.owner.as_deref() != Some(self.id.as_str()) {
                    return Err(format!(
                        "{port} is open in another session: it has to close it first."
                    ));
                }
                released.push((port.to_string(), open.baud, open.owner.clone()));
                serial::close(port);
            }
        }
        let mut output = String::new();
        let mut last = (Some(0), false, false);
        for step in &steps {
            let (out, code, timed_out, truncated) = match self
                .run_step(call, &step.command, step.touches_board, cancel)
                .await
            {
                Ok(done) => done,
                Err(error) => {
                    take_back(&released).await;
                    return Err(error);
                }
            };
            output.push_str(&format!("$ {}\n{}\n", step.command, out.trim_end()));
            last = (code, timed_out, truncated);
            if code != Some(0) {
                break;
            }
        }
        let reopened = take_back(&released).await;
        let mut facts = toolchains::summarize(tool, &output);
        if action == "boards" {
            let json_start = output.find(['[', '{']).unwrap_or(0);
            let boards = match tool {
                Tool::Arduino => toolchains::arduino_boards(
                    output[json_start..]
                        .lines()
                        .take_while(|l| !l.starts_with("$ "))
                        .collect::<Vec<_>>()
                        .join("\n")
                        .as_str(),
                ),
                Tool::PlatformIo => toolchains::pio_devices(
                    output[json_start..]
                        .lines()
                        .take_while(|l| !l.starts_with("$ "))
                        .collect::<Vec<_>>()
                        .join("\n")
                        .as_str(),
                ),
                _ => Vec::new(),
            };
            for b in boards {
                facts.push(format!(
                    "Board on {}: {}{}",
                    b.port,
                    // No board known: what the system calls the port (a Bluetooth link...).
                    b.name
                        .or(b.detail.map(|d| format!("no board known ({d})")))
                        .unwrap_or_else(|| "no board known".into()),
                    b.fqbn.map(|f| format!(" (fqbn {f})")).unwrap_or_default()
                ));
            }
        }
        if !facts.is_empty() {
            output.push_str("\nSummary:\n");
            for fact in facts {
                output.push_str(&format!("- {fact}\n"));
            }
        }
        for line in reopened {
            output.push_str(&format!("\n{line}\n"));
        }
        Ok(ToolResult::Command {
            output,
            exit_code: last.0,
            timed_out: last.1,
            truncated: last.2,
        })
    }

    // ---- camera ----

    async fn camera_action(
        &self,
        call: &ToolCall,
        action: &str,
        args: &Value,
    ) -> Result<ToolResult, String> {
        match action {
            "list" => {
                let cameras = camera::list().await?;
                if cameras.is_empty() {
                    return Ok(ToolResult::Text {
                        text: "No camera found. Plug in a webcam, or use a phone as one (Iriun, DroidCam or Camo, with its PC part running).".into(),
                    });
                }
                Ok(ToolResult::Text {
                    text: cameras
                        .iter()
                        .map(|c| format!("{}: {} ({})", c.index, c.name, c.detail))
                        .collect::<Vec<_>>()
                        .join("\n"),
                })
            }
            "capture" => {
                let index = args["camera"].as_u64().unwrap_or(0) as u32;
                let count = args["count"]
                    .as_u64()
                    .unwrap_or(1)
                    .clamp(1, camera::MAX_SHOTS as u64) as u32;
                let interval = Duration::from_millis(
                    args["interval_ms"].as_u64().unwrap_or(500).clamp(50, 5_000),
                );
                let crop = match args.get("crop").filter(|c| c.is_object()) {
                    Some(c) => Some(
                        camera::Crop {
                            x: c["x"].as_f64().unwrap_or(0.0),
                            y: c["y"].as_f64().unwrap_or(0.0),
                            width: c["width"].as_f64().unwrap_or(1.0),
                            height: c["height"].as_f64().unwrap_or(1.0),
                        }
                        .checked()?,
                    ),
                    None => None,
                };
                let what = if count > 1 {
                    format!(
                        "Take {count} pictures with camera {index}, {} ms apart",
                        interval.as_millis()
                    )
                } else {
                    format!("Take a picture with camera {index}")
                };
                self.allow_hardware(call, "camera", what, false).await?;
                let folder =
                    crate::attachments::folder(&self.shared.data_dir, &self.id).join("camera");
                let (camera, shots) = camera::capture(index, count, interval, crop, folder).await?;
                Ok(ToolResult::Capture { camera, shots })
            }
            other => Err(format!(
                "`{other}` is not a camera action: list or capture."
            )),
        }
    }

    // ---- mqtt ----

    fn my_link(&self) -> Result<Arc<mqtt::Link>, String> {
        mqtt::get(&self.id).ok_or_else(|| "Not connected: connect to a broker first.".to_string())
    }

    async fn mqtt_action(
        self: &Arc<Self>,
        call: &ToolCall,
        action: &str,
        args: &Value,
        cancel: &CancellationToken,
    ) -> Result<ToolResult, String> {
        let topics_of = |args: &Value| -> Vec<String> {
            args["topics"]
                .as_array()
                .map(|t| {
                    t.iter()
                        .filter_map(|v| v.as_str().map(|s| s.trim().to_string()))
                        .filter(|s| !s.is_empty())
                        .collect()
                })
                .unwrap_or_default()
        };
        let card = |link: &mqtt::Link, messages, note: Option<String>| ToolResult::Mqtt {
            broker: link.broker.clone(),
            messages,
            topics: link.topics(),
            note,
        };
        match action {
            "connect" => {
                let broker = text(args, "broker").ok_or("Give `broker`, for example localhost:1883.")?;
                let (host, port) = mqtt::parse_broker(broker)?;
                // A broker on the internet learns about this computer: asked like the web.
                let url = reqwest::Url::parse(&mqtt::broker_url(&host, port)).map_err(|e| e.to_string())?;
                if local_only(&url).await.is_err() {
                    self.allow_web(call, &format!("{host}:{port}"), "Connect to an MQTT broker").await?;
                }
                let link = mqtt::connect(&self.id, broker, text(args, "username"), args["password"].as_str()).await?;
                let topics = topics_of(args);
                if !topics.is_empty() {
                    link.subscribe(&topics).await?;
                    pause(listen(args, 1500), cancel).await?;
                }
                let messages = link.unread();
                Ok(card(&link, messages, Some(format!("Connected to {}.", link.broker))))
            }
            "subscribe" => {
                let link = self.my_link()?;
                let topics = topics_of(args);
                if topics.is_empty() {
                    return Err("Give `topics`, for example [\"home/#\"].".into());
                }
                link.subscribe(&topics).await?;
                pause(listen(args, 1500), cancel).await?;
                let messages = link.unread();
                Ok(card(&link, messages, Some(format!("Subscribed to {}.", topics.join(", ")))))
            }
            "read" => {
                let link = self.my_link()?;
                pause(listen(args, 0), cancel).await?;
                let mut messages = link.unread();
                let mut note = link.error().map(|e| format!("The link had a problem: {e}"));
                if messages.len() > MAX_LINES {
                    note = Some(format!("{} older messages left out.", messages.len() - MAX_LINES));
                    messages.drain(..messages.len() - MAX_LINES);
                }
                Ok(card(&link, messages, note))
            }
            "topics" => {
                let link = self.my_link()?;
                let topics = link.topics();
                Ok(ToolResult::Text {
                    text: if topics.is_empty() {
                        "No topics seen yet: subscribe to some (# for all) and wait a moment.".into()
                    } else {
                        topics.join("\n")
                    },
                })
            }
            "publish" => {
                let link = self.my_link()?;
                let topic = text(args, "topic").ok_or("Give `topic`.")?;
                let payload = args["payload"].as_str().unwrap_or_default();
                self.allow_hardware(
                    call,
                    &format!("mqtt-publish:{}", link.broker),
                    format!("Publish to {topic} on {}: {payload}", link.broker),
                    true,
                )
                .await?;
                let sent = link.publish(topic, payload, args["retain"].as_bool().unwrap_or(false)).await?;
                pause(listen(args, 800), cancel).await?;
                let mut messages = vec![sent];
                messages.extend(link.unread().into_iter().filter(|m| !m.sent));
                Ok(card(&link, messages, None))
            }
            "disconnect" => {
                let closed = mqtt::close(&self.id);
                Ok(ToolResult::Text {
                    text: if closed { "Disconnected." } else { "Was not connected." }.into(),
                })
            }
            other => Err(format!("`{other}` is not an mqtt action: connect, subscribe, read, topics, publish or disconnect.")),
        }
    }

    // ---- devices ----

    async fn devices_action(
        &self,
        call: &ToolCall,
        action: &str,
        args: &Value,
    ) -> Result<ToolResult, String> {
        let seconds = Duration::from_secs(args["seconds"].as_u64().unwrap_or(4).clamp(1, 30));
        match action {
            "discover" => {
                let mut services: Vec<String> = args["services"]
                    .as_array()
                    .map(|s| {
                        s.iter()
                            .filter_map(|v| v.as_str().map(str::to_string))
                            .collect()
                    })
                    .unwrap_or_default();
                if services.is_empty() {
                    services = mdns::SERVICES.iter().map(|s| s.to_string()).collect();
                }
                let devices = mdns::discover(services, seconds).await?;
                Ok(ToolResult::Text {
                    text: if devices.is_empty() {
                        format!(
                            "Nothing announced itself in {} s. A device must be on the same network (not a guest Wi-Fi) and announce mDNS; ESPHome and Arduino OTA do by default.",
                            seconds.as_secs()
                        )
                    } else {
                        devices
                            .iter()
                            .map(mdns::Device::line)
                            .collect::<Vec<_>>()
                            .join("\n")
                    },
                })
            }
            "http" => {
                let url = reqwest::Url::parse(text(args, "url").ok_or("Give `url`.")?)
                    .map_err(|e| format!("Not a URL: {e}"))?;
                if !matches!(url.scheme(), "http" | "https") {
                    return Err("Only http and https.".into());
                }
                let (address, special) = local_only(&url).await?;
                let method = text(args, "method").unwrap_or("GET").to_ascii_uppercase();
                let method = reqwest::Method::from_bytes(method.as_bytes())
                    .map_err(|_| format!("`{method}` is not a method."))?;
                let host = url.host_str().unwrap_or_default().to_string();
                if method != reqwest::Method::GET && method != reqwest::Method::HEAD {
                    self.allow_hardware(
                        call,
                        &format!("device:{host}"),
                        format!("{method} {url}"),
                        true,
                    )
                    .await?;
                } else if special {
                    self.allow_hardware(
                        call,
                        &format!("device:{host}"),
                        format!("Read {url} ({})", address.ip()),
                        false,
                    )
                    .await?;
                }
                let client = reqwest::Client::builder()
                    .timeout(Duration::from_secs(15))
                    .redirect(reqwest::redirect::Policy::none())
                    .resolve(&host, address)
                    .build()
                    .map_err(|e| e.to_string())?;
                let mut request = client.request(method, url.clone());
                if let Some(body) = args["body"].as_str() {
                    let json = serde_json::from_str::<Value>(body).is_ok();
                    request = request.body(body.to_string()).header(
                        "content-type",
                        if json {
                            "application/json"
                        } else {
                            "text/plain"
                        },
                    );
                }
                let response = request
                    .send()
                    .await
                    .map_err(|e| format!("{url} did not answer: {e}"))?;
                let status = response.status();
                let kind = response
                    .headers()
                    .get("content-type")
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or("")
                    .to_string();
                let mut body = response.text().await.unwrap_or_default();
                if body.len() > 20_000 {
                    let mut end = 20_000;
                    while !body.is_char_boundary(end) {
                        end -= 1;
                    }
                    body.truncate(end);
                    body.push_str("\n[cut]");
                }
                Ok(ToolResult::Text {
                    text: format!("{status} {kind}\n\n{body}"),
                })
            }
            "websocket" => {
                let url = reqwest::Url::parse(text(args, "url").ok_or("Give `url`.")?)
                    .map_err(|e| format!("Not a URL: {e}"))?;
                if !matches!(url.scheme(), "ws" | "wss") {
                    return Err("A WebSocket address starts with ws:// or wss://.".into());
                }
                let (address, special) = local_only(&url).await?;
                let message = args["message"].as_str();
                let host = url.host_str().unwrap_or_default().to_string();
                if let Some(message) = message {
                    self.allow_hardware(
                        call,
                        &format!("device:{host}"),
                        format!("Send to {url}: {message}"),
                        true,
                    )
                    .await?;
                } else if special {
                    self.allow_hardware(
                        call,
                        &format!("device:{host}"),
                        format!("Listen to {url} ({})", address.ip()),
                        false,
                    )
                    .await?;
                }
                use futures_util::{SinkExt, StreamExt};
                let connect = async {
                    let stream = tokio::net::TcpStream::connect(address)
                        .await
                        .map_err(|e| e.to_string())?;
                    tokio_tungstenite::client_async_tls(url.as_str(), stream)
                        .await
                        .map_err(|e| e.to_string())
                };
                let (mut socket, _) = tokio::time::timeout(Duration::from_secs(10), connect)
                    .await
                    .map_err(|_| format!("{url} did not answer in 10 s."))?
                    .map_err(|e| format!("Cannot connect to {url}: {e}"))?;
                if let Some(message) = message {
                    socket
                        .send(tokio_tungstenite::tungstenite::Message::Text(
                            message.to_string().into(),
                        ))
                        .await
                        .map_err(|e| e.to_string())?;
                }
                let mut got = Vec::new();
                let deadline = tokio::time::Instant::now() + seconds;
                while got.len() < 200 {
                    match tokio::time::timeout_at(deadline, socket.next()).await {
                        Ok(Some(Ok(tokio_tungstenite::tungstenite::Message::Text(t)))) => {
                            got.push(t.to_string())
                        }
                        Ok(Some(Ok(tokio_tungstenite::tungstenite::Message::Binary(b)))) => {
                            got.push(format!("[{} bytes]", b.len()))
                        }
                        Ok(Some(Ok(_))) => {}
                        Ok(Some(Err(e))) => {
                            got.push(format!("[closed: {e}]"));
                            break;
                        }
                        Ok(None) | Err(_) => break,
                    }
                }
                let _ = socket.close(None).await;
                Ok(ToolResult::Text {
                    text: if got.is_empty() {
                        format!("Connected; nothing came in {} s.", seconds.as_secs())
                    } else {
                        got.join("\n")
                    },
                })
            }
            other => Err(format!(
                "`{other}` is not a devices action: discover, http or websocket."
            )),
        }
    }

    // ---- simulator ----

    async fn simulator_action(
        self: &Arc<Self>,
        call: &ToolCall,
        action: &str,
        args: &Value,
        cancel: &CancellationToken,
    ) -> Result<ToolResult, String> {
        match action {
            "detect" => {
                let found: Vec<_> = [Tool::Wokwi, Tool::Qemu, Tool::Renode]
                    .iter()
                    .map(|t| toolchains::find(*t))
                    .collect();
                Ok(ToolResult::Text {
                    text: toolchains::report(&found),
                })
            }
            "start" => self.start_simulator(call, args, cancel).await,
            "output" | "stop" => {
                let pid = args["process_id"]
                    .as_u64()
                    .ok_or("Give `process_id` of the simulator.")? as u32;
                let run = hardware::status()
                    .simulators
                    .into_iter()
                    .find(|r| r.process_id == pid && r.session_id == self.id);
                let job = crate::wait::job(pid).filter(|_| run.is_some());
                let (Some(run), Some(job)) = (run, job) else {
                    return Err(format!(
                        "No simulator of this session runs as process {pid}."
                    ));
                };
                let mut state = SimulatorState::Running;
                let mut exit_code = None;
                if action == "stop" {
                    let _ = crate::process::stop(pid);
                    hardware::remove_simulator(pid);
                    state = SimulatorState::Stopped;
                } else if let Some(code) = job.exited() {
                    state = SimulatorState::Exited;
                    exit_code = code;
                    hardware::remove_simulator(pid);
                }
                Ok(ToolResult::Simulator {
                    simulator: run.kind,
                    state,
                    title: run.title,
                    output: job.tail(),
                    screenshot: None,
                    process_id: Some(pid),
                    exit_code,
                })
            }
            other => Err(format!(
                "`{other}` is not a simulator action: detect, start, output or stop."
            )),
        }
    }

    async fn start_simulator(
        self: &Arc<Self>,
        call: &ToolCall,
        args: &Value,
        cancel: &CancellationToken,
    ) -> Result<ToolResult, String> {
        let kind =
            match text(args, "simulator").ok_or("Give `simulator`: wokwi, qemu or renode.")? {
                "wokwi" => SimulatorKind::Wokwi,
                "qemu" => SimulatorKind::Qemu,
                "renode" => SimulatorKind::Renode,
                other => {
                    return Err(format!(
                        "`{other}` is not a simulator: wokwi, qemu or renode."
                    ))
                }
            };
        let root = PathBuf::from(self.info().project_path);
        // What a simulator runs comes from the project.
        let path = match text(args, "path") {
            Some(p) => {
                let (resolved, inside) = crate::tools::resolve_within(&root, &self.roots(), p);
                if !inside {
                    return Err(format!(
                        "{p} is outside the project folders: simulate firmware from the project."
                    ));
                }
                // `;` ends a Renode command, `,` an option of QEMU's -drive.
                if resolved
                    .display()
                    .to_string()
                    .contains([';', '"', ',', '\n', '\r'])
                {
                    return Err(format!(
                        "{} has characters a simulator cannot take (; , or quotes): move or rename it.",
                        resolved.display()
                    ));
                }
                Some(resolved)
            }
            None => None,
        };
        let tool = match kind {
            SimulatorKind::Wokwi => Tool::Wokwi,
            SimulatorKind::Qemu => Tool::Qemu,
            SimulatorKind::Renode => Tool::Renode,
        };
        let found = toolchains::find(tool);
        let mut exe = found
            .path
            .clone()
            .ok_or_else(|| format!("{} is not installed. {}", tool.name(), tool.install_hint()))?;
        let mut command;
        let mut env: Vec<(String, String)> = Vec::new();
        let mut shot = None;
        let timeout = args["timeout_seconds"].as_u64().unwrap_or(10).clamp(1, 600);
        let title;
        match kind {
            SimulatorKind::Wokwi => {
                let dir = path.clone().unwrap_or_else(|| root.clone());
                if !dir.join("wokwi.toml").is_file() {
                    return Err(format!(
                        "{} has no wokwi.toml. A Wokwi project needs wokwi.toml (the firmware to run) and diagram.json (the circuit): see docs.wokwi.com/vscode/project-config.",
                        dir.display()
                    ));
                }
                if std::env::var_os("WOKWI_CLI_TOKEN").is_none() {
                    let token_call = ToolCall {
                        id: call.id.clone(),
                        name: "shell".into(),
                        arguments:
                            json!({ "command": "wokwi-cli", "secrets": ["WOKWI_CLI_TOKEN"] })
                                .to_string(),
                    };
                    let used = self.secret_gate(&token_call).await.map_err(|_| {
                        "Wokwi needs a CI token: get a free one at wokwi.com/dashboard/ci and save it in Henia's vault as WOKWI_CLI_TOKEN.".to_string()
                    })?;
                    env.extend(self.secret_values(&used));
                }
                title = dir
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| "wokwi".into());
                command = tokio::process::Command::new(&exe);
                crate::process::hide_window(&mut command);
                command
                    .arg(&dir)
                    .arg("--timeout")
                    .arg((timeout * 1000).to_string());
                if let Some(expect) = text(args, "expect_text") {
                    command.arg("--expect-text").arg(expect);
                }
                if let Some(part) = text(args, "screenshot_part") {
                    let file = crate::attachments::folder(&self.shared.data_dir, &self.id)
                        .join("simulator")
                        .join(format!("wokwi-{}.png", now_ms()));
                    if let Some(parent) = file.parent() {
                        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
                    }
                    command
                        .arg("--screenshot-part")
                        .arg(part)
                        .arg("--screenshot-time")
                        .arg((timeout * 1000).saturating_sub(100).to_string())
                        .arg("--screenshot-file")
                        .arg(&file);
                    shot = Some(file);
                }
            }
            SimulatorKind::Qemu => {
                let file = path
                    .clone()
                    .ok_or("Give `path` of the firmware (an ELF, or a flash image for ESP32).")?;
                let arch = text(args, "arch").unwrap_or("arm");
                if machine_bad(text(args, "machine")) {
                    return Err("`machine` is a name like lm3s6965evb or esp32.".into());
                }
                if !["arm", "aarch64", "riscv32", "riscv64", "xtensa"].contains(&arch) {
                    return Err(format!(
                        "`{arch}` is not an arch: arm, aarch64, riscv32, riscv64 or xtensa."
                    ));
                }
                let machine = text(args, "machine").ok_or("Give `machine`, for example lm3s6965evb, mps2-an385 or esp32 (`qemu-system-arm -M help` lists them).")?;
                let wanted = format!("qemu-system-{arch}");
                if let Some(other) = toolchains::which(&wanted).or_else(|| {
                    exe.parent()
                        .map(|d| d.join(format!("{wanted}{}", std::env::consts::EXE_SUFFIX)))
                        .filter(|p| p.is_file())
                }) {
                    exe = other;
                } else {
                    return Err(format!(
                        "{wanted} is not installed. {}",
                        Tool::Qemu.install_hint()
                    ));
                }
                title = format!(
                    "{machine}: {}",
                    file.file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_default()
                );
                command = tokio::process::Command::new(&exe);
                crate::process::hide_window(&mut command);
                command.args(["-nographic", "-M", machine, "-serial", "mon:stdio"]);
                if arch == "xtensa" || machine.starts_with("esp32") {
                    command
                        .arg("-drive")
                        .arg(format!("file={},if=mtd,format=raw", file.display()));
                } else {
                    command.arg("-kernel").arg(&file);
                }
            }
            SimulatorKind::Renode => {
                let script = path
                    .clone()
                    .ok_or("Give `path` of a Renode script (.resc).")?;
                title = script
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default();
                command = tokio::process::Command::new(&exe);
                crate::process::hide_window(&mut command);
                command
                    .args(["--disable-xwt", "--console", "-e"])
                    .arg(format!("include @{}; start", script.display()));
            }
        }
        self.allow_hardware(
            call,
            "simulator",
            format!(
                "Start the {} simulator: {title}\n{}",
                tool.name(),
                exe.display()
            ),
            true,
        )
        .await?;
        command.current_dir(&root);
        for (key, value) in &env {
            command.env(key, value);
        }
        let pid = crate::wait::start_job(command, &self.id)?;
        let job = crate::wait::job(pid).ok_or("The simulator ended before it started.")?;
        hardware::add_simulator(SimulatorRun {
            kind,
            process_id: pid,
            session_id: self.id.clone(),
            title: title.clone(),
            started_at: now_ms(),
        });
        // Wokwi runs to its timeout; QEMU and Renode keep running: their first output.
        let wait_for = if kind == SimulatorKind::Wokwi {
            Duration::from_secs(timeout + 60)
        } else {
            Duration::from_secs(4)
        };
        let started = tokio::time::Instant::now();
        while job.exited().is_none() && started.elapsed() < wait_for {
            if let Err(stopped) = pause(Duration::from_millis(200), cancel).await {
                let _ = crate::process::stop(pid);
                hardware::remove_simulator(pid);
                return Err(stopped);
            }
        }
        let output = job.tail();
        let exited = job.exited();
        let (state, exit_code, text) = match (kind, exited) {
            (SimulatorKind::Wokwi, Some(code)) => {
                let (passed, _) = toolchains::wokwi_outcome(&output);
                let failed = passed == Some(false) || code.is_some_and(|c| c != 0);
                (
                    if failed {
                        SimulatorState::Failed
                    } else {
                        SimulatorState::Exited
                    },
                    code,
                    output.clone(),
                )
            }
            (_, Some(code)) => (
                if code == Some(0) {
                    SimulatorState::Exited
                } else {
                    SimulatorState::Failed
                },
                code,
                output.clone(),
            ),
            (_, None) => (SimulatorState::Running, None, output.clone()),
        };
        if state != SimulatorState::Running {
            hardware::remove_simulator(pid);
        }
        Ok(ToolResult::Simulator {
            simulator: kind,
            state,
            title,
            output: text,
            screenshot: shot
                .filter(|f| f.is_file())
                .map(|f| f.display().to_string()),
            process_id: Some(pid),
            exit_code,
        })
    }
}

/// Opens again the ports Henia let go of for a tool, and says how it went. A board with
/// native USB (ESP32-S3, Pico) comes back as a new device after its reset: a few tries.
async fn take_back(released: &[(String, u32, Option<String>)]) -> Vec<String> {
    let mut said = Vec::new();
    for (port, baud, owner) in released {
        let mut outcome = Err(String::new());
        for attempt in 0..5 {
            if attempt > 0 {
                tokio::time::sleep(Duration::from_millis(700)).await;
            }
            let (name, owner) = (port.clone(), owner.clone());
            let baud = *baud;
            outcome = tokio::task::spawn_blocking(move || {
                serial::open(&name, baud, owner.as_deref()).map(|_| ())
            })
            .await
            .unwrap_or_else(|e| Err(e.to_string()));
            if outcome.is_ok() {
                break;
            }
        }
        said.push(match outcome {
            Ok(()) => format!("Henia closed {port} for the tool and opened it again after."),
            Err(error) => format!(
                "Henia closed {port} for the tool and could not open it again: {error} Open it again when the board is back."
            ),
        });
    }
    said
}

/// A QEMU machine name that could be taken for an option or holds anything odd.
fn machine_bad(machine: Option<&str>) -> bool {
    machine.is_some_and(|m| {
        m.starts_with('-')
            || !m
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c))
    })
}

fn clock(at: u64) -> String {
    chrono::DateTime::from_timestamp_millis(at as i64)
        .map(|t| {
            t.with_timezone(&chrono::Local)
                .format("%H:%M:%S%.3f")
                .to_string()
        })
        .unwrap_or_default()
}

/// A hardware result as the model reads it.
pub(crate) fn model_text(result: &ToolResult) -> String {
    match result {
        ToolResult::Serial {
            port,
            baud,
            lines,
            note,
        } => {
            let mut out = format!("{port} at {baud} baud.");
            if let Some(note) = note {
                out.push_str(&format!(" {note}"));
            }
            if lines.is_empty() {
                out.push_str("\nNothing new from the port.");
            }
            for line in lines {
                let arrow = if line.dir == SerialDir::Tx { ">" } else { "<" };
                out.push_str(&format!("\n[{}] {arrow} {}", clock(line.at), line.text));
            }
            out
        }
        ToolResult::Capture { camera, shots } => {
            let mut out = format!(
                "{} picture(s) from {camera}. They come next as images to a model that sees \
                 images; if you do not see them, tell the user so instead of guessing what \
                 they show.",
                shots.len()
            );
            for shot in shots {
                out.push_str(&format!(
                    "\n- {} ({}x{}, {})",
                    shot.path,
                    shot.width,
                    shot.height,
                    clock(shot.at)
                ));
            }
            out
        }
        ToolResult::Mqtt {
            broker,
            messages,
            topics,
            note,
        } => {
            let mut out = format!("Broker {broker}.");
            if let Some(note) = note {
                out.push_str(&format!(" {note}"));
            }
            if !topics.is_empty() {
                out.push_str(&format!("\nTopics seen: {}", topics.join(", ")));
            }
            if messages.is_empty() {
                out.push_str("\nNo new messages.");
            }
            for m in messages {
                let what = if m.sent {
                    "sent"
                } else if m.retained {
                    "retained"
                } else {
                    "got"
                };
                out.push_str(&format!(
                    "\n[{}] {what} {}: {}",
                    clock(m.at),
                    m.topic,
                    m.payload
                ));
            }
            out
        }
        ToolResult::Simulator {
            simulator,
            state,
            title,
            output,
            screenshot,
            process_id,
            exit_code,
        } => {
            let name = match simulator {
                SimulatorKind::Wokwi => "Wokwi",
                SimulatorKind::Qemu => "QEMU",
                SimulatorKind::Renode => "Renode",
            };
            let status = match (state, exit_code) {
                (SimulatorState::Running, _) => format!(
                    "running as process {}: read more with output, wait_for its output, stop it when done",
                    process_id.unwrap_or_default()
                ),
                (SimulatorState::Stopped, _) => "stopped".into(),
                (SimulatorState::Exited, code) => format!("finished (exit code {})", code.map(|c| c.to_string()).unwrap_or_else(|| "none".into())),
                (SimulatorState::Failed, code) => format!("failed (exit code {})", code.map(|c| c.to_string()).unwrap_or_else(|| "none".into())),
            };
            let mut out = format!("{name}, {title}: {status}.\n{output}");
            if let Some(shot) = screenshot {
                out.push_str(&format!("\nShot of the circuit: {shot}"));
            }
            out
        }
        other => super::tool_result_text(other),
    }
}

/// The pictures of a result, as files.
fn pictures(result: &ToolResult) -> Vec<String> {
    match result {
        ToolResult::Capture { shots, .. } => shots.iter().map(|s| s.path.clone()).collect(),
        ToolResult::Simulator {
            screenshot: Some(shot),
            ..
        } => vec![shot.clone()],
        _ => Vec::new(),
    }
}

fn data_url(path: &str) -> Option<String> {
    let bytes = std::fs::read(path).ok()?;
    Some(format!(
        "data:image/png;base64,{}",
        base64::engine::general_purpose::STANDARD.encode(bytes)
    ))
}

/// For a model that sees images: the pictures of the latest camera and simulator results
/// go after the tool results that brought them, as a user message. Older ones stay as
/// paths in the text, to keep the context small.
pub(super) fn attach_images(messages: &[Message], chat: &mut Vec<ChatMessage>) {
    let mut found: Vec<(String, Vec<String>)> = messages
        .iter()
        .rev()
        .filter(|m| m.role == Role::Tool && !m.trimmed)
        .filter_map(|m| {
            let files = pictures(m.tool_result.as_ref()?);
            (!files.is_empty()).then(|| (m.tool_call_id.clone().unwrap_or_default(), files))
        })
        .take(IMAGE_RESULTS)
        .collect();
    found.reverse();
    for (call_id, files) in found {
        let Some(at) = chat
            .iter()
            .position(|c| matches!(c, ChatMessage::Tool { call_id: id, .. } if *id == call_id))
        else {
            continue;
        };
        // After the last of the tool results that answer the same message.
        let mut end = at + 1;
        while matches!(chat.get(end), Some(ChatMessage::Tool { .. })) {
            end += 1;
        }
        let images: Vec<String> = files.iter().filter_map(|f| data_url(f)).collect();
        if images.is_empty() {
            continue;
        }
        let text = format!(
            "The picture{} of the tool call {call_id}:",
            if images.len() > 1 { "s" } else { "" }
        );
        chat.insert(end, ChatMessage::UserImages { text, images });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use henia_protocol::CaptureShot;

    #[tokio::test]
    async fn an_ipv4_address_inside_ipv6_is_not_taken_for_a_local_one() {
        // 8.8.8.8 through NAT64 and as an IPv4-compatible address: on the internet.
        for url in ["http://[64:ff9b::808:808]:1883", "http://[::808:808]:1883"] {
            let url = reqwest::Url::parse(url).unwrap();
            assert!(local_only(&url).await.is_err(), "{url}");
        }
        // A private IPv4 address inside stays local.
        let url = reqwest::Url::parse("http://[64:ff9b::c0a8:10a]:80").unwrap();
        assert!(local_only(&url).await.is_ok());
        let url = reqwest::Url::parse("http://[::1]:1883").unwrap();
        assert!(local_only(&url).await.is_ok());
        // Another NAT64 layout: the IPv4 host is unknown, so not local.
        let url = reqwest::Url::parse("http://[64:ff9b:1::808:808]:80").unwrap();
        assert!(local_only(&url).await.is_err());
        // This computer through NAT64 is still special: it is always asked about.
        let url = reqwest::Url::parse("http://[64:ff9b::7f00:1]:80").unwrap();
        assert!(local_only(&url).await.unwrap().1);
    }

    #[test]
    fn pictures_follow_every_tool_result_of_their_message() {
        let dir = tempfile::tempdir().unwrap();
        let shot = dir.path().join("shot.png");
        image::RgbImage::new(4, 3).save(&shot).unwrap();
        let call = |id: &str, name: &str| ToolCall {
            id: id.into(),
            name: name.into(),
            arguments: "{}".into(),
        };
        let messages = vec![
            Message {
                role: Role::User,
                text: "look".into(),
                ..super::super::blank_message("1".into())
            },
            Message {
                tool_calls: vec![call("cam", "camera"), call("rd", "serial")],
                ..super::super::blank_message("2".into())
            },
            Message {
                role: Role::Tool,
                tool_call_id: Some("cam".into()),
                tool_result: Some(ToolResult::Capture {
                    camera: "Webcam".into(),
                    shots: vec![CaptureShot {
                        path: shot.display().to_string(),
                        width: 4,
                        height: 3,
                        at: 1,
                    }],
                }),
                ..super::super::blank_message("3".into())
            },
            Message {
                role: Role::Tool,
                tool_call_id: Some("rd".into()),
                tool_result: Some(ToolResult::Text { text: "ok".into() }),
                ..super::super::blank_message("4".into())
            },
            Message {
                role: Role::User,
                text: "next".into(),
                ..super::super::blank_message("5".into())
            },
        ];
        let mut chat = super::super::chat_messages(&messages);
        attach_images(&messages, &mut chat);
        let kinds: Vec<&str> = chat
            .iter()
            .map(|c| match c {
                ChatMessage::User(_) | ChatMessage::Note(_) => "user",
                ChatMessage::Assistant { .. } => "assistant",
                ChatMessage::Tool { .. } => "tool",
                ChatMessage::UserImages { .. } => "images",
                ChatMessage::System(_) => "system",
            })
            .collect();
        // Never between the results of one message: after both.
        assert_eq!(
            kinds,
            ["user", "assistant", "tool", "tool", "images", "user"]
        );
        let ChatMessage::UserImages { text, images } = &chat[4] else {
            panic!()
        };
        assert!(text.contains("cam"));
        assert!(images[0].starts_with("data:image/png;base64,iVBOR"));
        // The model is told to say so when it cannot see them.
        let said = model_text(messages[2].tool_result.as_ref().unwrap());
        assert!(said.contains("if you do not see them"), "{said}");
    }
}
