//! Hardware tools end to end with stand-ins: a board on a serial port that answers what it
//! is sent (no virtual port driver is needed on Windows), and a small MQTT broker over
//! TCP. The agent opens the port at a speed it finds itself, writes (the user is asked
//! once), waits for lines, reads the plotted numbers; the session's port is released when
//! it is deleted, the monitor's on "Stop all", and an unplugged board closes its port.

use std::collections::VecDeque;
use std::io::ErrorKind;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use henia_core::data::DataDir;
use henia_core::serial::{self, Link};
use henia_core::App;
use henia_protocol::{
    Command, Event, LineEnding, PermissionDecision, PermissionKind, ProviderInput, ProviderKind,
    ResponseData, RunTarget, SerialDir, SerialPortInfo, SerialPortKind, ToolResult,
};
use henia_provider::mock::{MockServer, Reply};
use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

/// Ports and MQTT links are process-wide, and "Stop all" in one test would close the
/// other's link: the tests here run one at a time.
static ONE_AT_A_TIME: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

async fn ok(app: &App, command: Command) -> ResponseData {
    app.handle(command).await.expect("command failed")
}

fn call(id: &str, name: &str, arguments: Value) -> Reply {
    Reply::tool_calls(&[(id, name, &arguments.to_string())])
}

/// An app with a provider whose model makes `replies`, and a session in `project`.
async fn session_with(
    data: &std::path::Path,
    project: &std::path::Path,
    replies: Vec<Reply>,
) -> (std::sync::Arc<App>, String, MockServer) {
    let app = App::open(&DataDir {
        path: data.to_path_buf(),
        portable: true,
    })
    .unwrap();
    let agent = MockServer::start(replies).await;
    ok(
        &app,
        Command::SaveProvider {
            provider: ProviderInput {
                id: Some("main".into()),
                name: "main".into(),
                kind: ProviderKind::OpenaiCompatible,
                base_url: agent.url.clone(),
                api_key: None,
                role: Default::default(),
            },
        },
    )
    .await;
    let ResponseData::Session { session } = ok(
        &app,
        Command::CreateSession {
            group_id: None,
            project_path: project.display().to_string(),
            agent_id: None,
            parent_id: None,
            target: Some(RunTarget::Henia {
                provider_id: "main".into(),
                model: "m".into(),
            }),
        },
    )
    .await
    else {
        panic!()
    };
    (app, session.info.id, agent)
}

/// Sends a message and answers every question with `decision`, until the turn ends.
/// Returns the results and the questions asked.
async fn run_turn(
    app: &App,
    id: &str,
    decision: PermissionDecision,
) -> (
    Vec<(ToolResult, bool)>,
    Vec<henia_protocol::PermissionRequest>,
) {
    let mut events = app.subscribe();
    ok(
        app,
        Command::SendMessage {
            session_id: id.to_string(),
            text: "Go".into(),
            delivery: None,
        },
    )
    .await;
    let mut results = Vec::new();
    let mut asked = Vec::new();
    loop {
        let (sid, event) = tokio::time::timeout(Duration::from_secs(60), events.recv())
            .await
            .expect("timed out")
            .unwrap();
        match event {
            Event::PermissionRequested { request } if sid == id => {
                asked.push(request.clone());
                ok(
                    app,
                    Command::ResolvePermission {
                        session_id: id.to_string(),
                        request_id: request.request_id,
                        decision: decision.clone(),
                    },
                )
                .await;
            }
            Event::ToolCallFinished {
                result, is_error, ..
            } if sid == id => results.push((result, is_error)),
            Event::TurnFinished { .. } if sid == id => break,
            _ => {}
        }
    }
    (results, asked)
}

// ---- A board on a serial port ----

/// The board: prints its sensor every 50 ms at 9600 baud, answers `hello` with `ready`
/// and `LED ON` with `ack LED ON` a moment later.
struct Board {
    outgoing: Mutex<VecDeque<u8>>,
    received: Mutex<Vec<u8>>,
    unplugged: AtomicBool,
    stop: AtomicBool,
    led_on: AtomicBool,
}

impl Board {
    fn say(&self, text: &str) {
        self.outgoing.lock().unwrap().extend(text.as_bytes());
    }
}

struct FakePort {
    board: Arc<Board>,
    baud: u32,
}

const BOARD_BAUD: u32 = 9600;

impl Link for FakePort {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.board.unplugged.load(Ordering::SeqCst) {
            return Err(std::io::Error::other(
                "The device does not recognize the command",
            ));
        }
        let mut out = self.board.outgoing.lock().unwrap();
        if out.is_empty() {
            drop(out);
            std::thread::sleep(Duration::from_millis(5));
            return Err(ErrorKind::TimedOut.into());
        }
        let n = buf.len().min(out.len());
        for (i, byte) in out.drain(..n).enumerate() {
            // At another speed the bits come out as noise.
            buf[i] = if self.baud == BOARD_BAUD {
                byte
            } else {
                (byte ^ 0x5a) | 0x80
            };
        }
        Ok(n)
    }

    fn write_all(&mut self, data: &[u8]) -> std::io::Result<()> {
        self.board.received.lock().unwrap().extend_from_slice(data);
        let text = String::from_utf8_lossy(data).to_string();
        let board = self.board.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(300));
            if text.starts_with("hello") {
                board.say("ready\n");
            }
            if text.starts_with("LED ON") {
                board.led_on.store(true, Ordering::SeqCst);
                board.say("ack LED ON\n");
            }
        });
        Ok(())
    }
}

fn plug_in_board() -> Arc<Board> {
    let board = Arc::new(Board {
        outgoing: Mutex::new(VecDeque::new()),
        received: Mutex::new(Vec::new()),
        unplugged: AtomicBool::new(false),
        stop: AtomicBool::new(false),
        led_on: AtomicBool::new(false),
    });
    let printing = board.clone();
    std::thread::spawn(move || {
        while !printing.stop.load(Ordering::SeqCst) {
            if printing.outgoing.lock().unwrap().len() < 4096 {
                printing.say("temp:21.5,hum:40\n");
                if printing.led_on.load(Ordering::SeqCst) {
                    printing.say("state LED ON\n");
                }
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    });
    let opened = board.clone();
    serial::set_fakes_for_tests(
        Some(Arc::new(move |name: &str, baud: u32| {
            if name == "COM3" {
                Ok(Box::new(FakePort {
                    board: opened.clone(),
                    baud,
                }) as Box<dyn Link>)
            } else {
                Err(format!("{name} is busy"))
            }
        })),
        Some(Arc::new(|| {
            vec![
                SerialPortInfo {
                    name: "COM6".into(),
                    kind: SerialPortKind::Bluetooth,
                    vid: None,
                    pid: None,
                    serial_number: None,
                    manufacturer: None,
                    product: None,
                    board: None,
                    baud: None,
                },
                SerialPortInfo {
                    name: "COM3".into(),
                    kind: SerialPortKind::Usb,
                    vid: Some(0x2341),
                    pid: Some(0x0043),
                    serial_number: Some("8573531393235".into()),
                    manufacturer: Some("Arduino LLC".into()),
                    product: None,
                    board: serial::guess_board(0x2341, 0x0043).map(str::to_string),
                    baud: None,
                },
            ]
        })),
    );
    board
}

async fn until(what: &str, check: impl Fn() -> bool) {
    for _ in 0..200 {
        if check() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("never happened: {what}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_board_on_a_serial_port() {
    let _turn = ONE_AT_A_TIME.lock().await;
    let board = plug_in_board();
    let data = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();

    // The list puts USB first and names the board.
    let ports = serial::list();
    assert_eq!(ports[0].name, "COM3");
    assert_eq!(ports[0].board.as_deref(), Some("Arduino Uno"));
    // The speed is found by listening.
    let (baud, sample) = serial::detect_baud("COM3", Duration::from_millis(300)).unwrap();
    assert_eq!(baud, BOARD_BAUD);
    assert!(sample.contains("temp:21.5"), "{sample}");

    let (app, id, _agent) = session_with(
        data.path(),
        project.path(),
        vec![
            call("s1", "serial", json!({ "action": "list" })),
            call("s2", "serial", json!({ "action": "open", "port": "COM3", "baud": "auto" })),
            call("s3", "serial", json!({ "action": "write", "port": "COM3", "text": "hello" })),
            call("s4", "serial", json!({ "action": "write", "port": "COM3", "text": "LED ON", "listen_ms": 0 })),
            call(
                "s5",
                "wait_for",
                json!({ "conditions": [{ "kind": "serial", "port": "COM3", "pattern": "^state LED ON$" }], "timeout_seconds": 10 }),
            ),
            call("s6", "serial", json!({ "action": "read", "port": "COM3", "listen_ms": 200 })),
            call("s7", "firmware", json!({ "action": "detect" })),
            call("s8", "serial", json!({ "action": "write", "port": "COM9", "text": "x" })),
            Reply::text("Done."),
        ],
    )
    .await;
    let mut events = app.subscribe();
    let (results, asked) =
        run_turn(&app, &id, PermissionDecision::AllowAlways { prefix: None }).await;
    assert_eq!(results.len(), 8, "{results:#?}");

    // One question for writing to the board, then none for the rest of the session.
    assert_eq!(asked.len(), 1, "{asked:#?}");
    assert_eq!(asked[0].kind, PermissionKind::Hardware);
    assert!(
        asked[0]
            .command
            .as_deref()
            .unwrap()
            .contains("COM3 (Arduino Uno)"),
        "{:?}",
        asked[0].command
    );

    match &results[0] {
        (ToolResult::Text { text }, false) => {
            assert!(
                text.starts_with("COM3 USB 2341:0043, Arduino Uno"),
                "{text}"
            );
            assert!(text.contains("COM6 (bluetooth)"), "{text}");
        }
        other => panic!("{other:?}"),
    }
    match &results[1] {
        (
            ToolResult::Serial {
                port,
                baud,
                lines,
                note,
            },
            false,
        ) => {
            assert_eq!((port.as_str(), *baud), ("COM3", BOARD_BAUD));
            assert!(
                note.as_deref()
                    .unwrap()
                    .contains("Found the speed: 9600 baud"),
                "{note:?}"
            );
            assert!(lines.iter().any(|l| l.text == "temp:21.5,hum:40"));
        }
        other => panic!("{other:?}"),
    }
    match &results[2] {
        (ToolResult::Serial { lines, .. }, false) => {
            // What came since the open, the line sent, then the reply.
            let sent = lines
                .iter()
                .position(|l| l.dir == SerialDir::Tx)
                .expect("the sent line");
            assert_eq!(lines[sent].text, "hello");
            assert!(
                lines[sent..].iter().any(|l| l.text == "ready"),
                "the reply: {lines:#?}"
            );
        }
        other => panic!("{other:?}"),
    }
    match &results[4] {
        (ToolResult::Text { text }, false) => {
            assert!(text.contains("COM3 printed: state LED ON"), "{text}")
        }
        other => panic!("{other:?}"),
    }
    match &results[5] {
        (ToolResult::Serial { lines, .. }, false) => {
            let plotted = lines
                .iter()
                .find(|l| !l.values.is_empty())
                .expect("numbers");
            assert_eq!(plotted.values[0].key, "temp");
            assert_eq!(plotted.values[1].value, 40.0);
            // What was read before is not read again.
            assert!(!lines.iter().any(|l| l.text == "ready"));
        }
        other => panic!("{other:?}"),
    }
    match &results[6] {
        (ToolResult::Text { text }, false) => {
            assert!(text.contains("arduino-cli"), "{text}");
            assert!(text.contains("wokwi-cli"), "{text}");
        }
        other => panic!("{other:?}"),
    }
    assert!(
        matches!(&results[7], (ToolResult::Text { text }, true) if text.contains("COM9 is not open"))
    );
    assert_eq!(&*board.received.lock().unwrap(), b"hello\nLED ON\n");

    // The monitor saw the lines live, and the port in the status.
    let mut saw_data = false;
    let mut saw_open = false;
    while let Ok((_, event)) = events.try_recv() {
        match event {
            Event::SerialData { port, lines } if port == "COM3" && !lines.is_empty() => {
                saw_data = true
            }
            Event::HardwareUpdated { hardware }
                if hardware
                    .ports
                    .iter()
                    .any(|p| p.port == "COM3" && p.session_id.as_deref() == Some(id.as_str())) =>
            {
                saw_open = true
            }
            _ => {}
        }
    }
    assert!(saw_data && saw_open);

    // One owner at a time: the monitor cannot take the agent's port.
    let taken = app
        .handle(Command::OpenSerial {
            port: "COM3".into(),
            baud: 9600,
        })
        .await
        .unwrap_err();
    assert!(taken.contains("an agent session"), "{taken}");
    let ResponseData::SerialLines { lines, .. } = ok(
        &app,
        Command::SerialHistory {
            port: "COM3".into(),
        },
    )
    .await
    else {
        panic!()
    };
    assert!(lines.len() > 5);

    // Archiving the session lets go of its port.
    ok(
        &app,
        Command::ArchiveSession {
            session_id: id.clone(),
        },
    )
    .await;
    assert!(serial::get("COM3").is_none(), "released on archive");
    // Deleting it too.
    ok(
        &app,
        Command::DeleteSession {
            session_id: id.clone(),
            force: true,
        },
    )
    .await;
    assert!(
        serial::get("COM3").is_none(),
        "the port is released with the session"
    );

    // The user's monitor: open, send, and "Stop all".
    ok(
        &app,
        Command::OpenSerial {
            port: "COM3".into(),
            baud: 9600,
        },
    )
    .await;
    let ResponseData::Hardware { hardware } = ok(&app, Command::GetHardware).await else {
        panic!()
    };
    assert_eq!(hardware.ports[0].session_id, None);
    ok(
        &app,
        Command::WriteSerial {
            port: "COM3".into(),
            text: "4C 45 44".into(),
            ending: LineEnding::None,
            hex: true,
        },
    )
    .await;
    assert!(board.received.lock().unwrap().ends_with(b"LED"));
    let ResponseData::Hardware { hardware } = ok(&app, Command::StopAllHardware).await else {
        panic!()
    };
    assert!(hardware.ports.is_empty());
    assert!(serial::get("COM3").is_none());

    // An unplugged board closes its port and says why.
    let port = serial::open("COM3", 9600, None).unwrap();
    board.unplugged.store(true, Ordering::SeqCst);
    until("the port closes", || serial::get("COM3").is_none()).await;
    assert!(
        port.last(1)[0].text.contains("stopped answering"),
        "{:?}",
        port.last(1)
    );

    board.stop.store(true, Ordering::SeqCst);
    serial::set_fakes_for_tests(None, None);
}

// ---- A small MQTT broker ----

fn packet(first: u8, body: &[u8]) -> Vec<u8> {
    let mut out = vec![first];
    let mut length = body.len();
    loop {
        let mut byte = (length % 128) as u8;
        length /= 128;
        if length > 0 {
            byte |= 0x80;
        }
        out.push(byte);
        if length == 0 {
            break;
        }
    }
    out.extend_from_slice(body);
    out
}

fn string_at(body: &[u8], at: usize) -> (String, usize) {
    let len = u16::from_be_bytes([body[at], body[at + 1]]) as usize;
    (
        String::from_utf8_lossy(&body[at + 2..at + 2 + len]).into_owned(),
        at + 2 + len,
    )
}

type Clients = Arc<
    Mutex<
        Vec<(
            Arc<Mutex<Vec<String>>>,
            tokio::sync::mpsc::UnboundedSender<Vec<u8>>,
        )>,
    >,
>;

/// MQTT 3.1.1 enough for the tools: connect, subscribe, publish at QoS 0 and 1, ping.
async fn start_broker() -> u16 {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let clients: Clients = Arc::new(Mutex::new(Vec::new()));
    tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                return;
            };
            let clients = clients.clone();
            tokio::spawn(async move {
                let (mut reader, mut writer) = stream.into_split();
                let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<Vec<u8>>();
                tokio::spawn(async move {
                    while let Some(bytes) = rx.recv().await {
                        if writer.write_all(&bytes).await.is_err() {
                            return;
                        }
                    }
                });
                let filters = Arc::new(Mutex::new(Vec::<String>::new()));
                clients.lock().unwrap().push((filters.clone(), tx.clone()));
                loop {
                    let Some((first, body)) = read_any(&mut reader).await else {
                        return;
                    };
                    match first >> 4 {
                        1 => {
                            let _ = tx.send(vec![0x20, 0x02, 0x00, 0x00]);
                        }
                        8 => {
                            let mut at = 2;
                            let mut granted = Vec::new();
                            while at < body.len() {
                                let (filter, next) = string_at(&body, at);
                                filters.lock().unwrap().push(filter);
                                at = next + 1;
                                granted.push(0u8);
                            }
                            let mut ack = body[..2].to_vec();
                            ack.extend(granted);
                            let _ = tx.send(packet(0x90, &ack));
                        }
                        3 => {
                            let qos = (first >> 1) & 3;
                            let (topic, mut at) = string_at(&body, 0);
                            if qos > 0 {
                                let _ = tx.send(vec![0x40, 0x02, body[at], body[at + 1]]);
                                at += 2;
                            }
                            let payload = &body[at..];
                            let mut out = (topic.len() as u16).to_be_bytes().to_vec();
                            out.extend(topic.as_bytes());
                            out.extend(payload);
                            let forward = packet(0x30, &out);
                            for (filters, sender) in clients.lock().unwrap().iter() {
                                if filters
                                    .lock()
                                    .unwrap()
                                    .iter()
                                    .any(|f| henia_core::mqtt::matches(f, &topic))
                                {
                                    let _ = sender.send(forward.clone());
                                }
                            }
                        }
                        12 => {
                            let _ = tx.send(vec![0xd0, 0x00]);
                        }
                        14 => return,
                        _ => {}
                    }
                }
            });
        }
    });
    port
}

async fn read_any(reader: &mut tokio::net::tcp::OwnedReadHalf) -> Option<(u8, Vec<u8>)> {
    let first = reader.read_u8().await.ok()?;
    let mut length = 0usize;
    let mut shift = 0;
    loop {
        let byte = reader.read_u8().await.ok()?;
        length |= ((byte & 0x7f) as usize) << shift;
        if byte & 0x80 == 0 {
            break;
        }
        shift += 7;
    }
    let mut body = vec![0; length];
    reader.read_exact(&mut body).await.ok()?;
    Some((first, body))
}

#[tokio::test(flavor = "multi_thread")]
async fn devices_over_mqtt() {
    let _turn = ONE_AT_A_TIME.lock().await;
    let port = start_broker().await;
    // A device: publishes its temperature and listens for its LED.
    let mut options = rumqttc::MqttOptions::new("device", "127.0.0.1", port);
    options.set_keep_alive(Duration::from_secs(10));
    let (device, mut device_events) = rumqttc::AsyncClient::new(options, 16);
    let (led_tx, mut led_rx) = tokio::sync::mpsc::unbounded_channel::<String>();
    tokio::spawn(async move {
        while let Ok(event) = device_events.poll().await {
            if let rumqttc::Event::Incoming(rumqttc::Packet::Publish(p)) = event {
                let _ = led_tx.send(String::from_utf8_lossy(&p.payload).into_owned());
            }
        }
    });
    device
        .subscribe("home/led", rumqttc::QoS::AtMostOnce)
        .await
        .unwrap();
    let publisher = device.clone();
    let publishing = tokio::spawn(async move {
        let mut n = 0;
        loop {
            n += 1;
            let _ = publisher
                .publish(
                    "home/kitchen/temp",
                    rumqttc::QoS::AtMostOnce,
                    false,
                    format!("2{}.5", n % 10),
                )
                .await;
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    });

    let data = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let broker = format!("127.0.0.1:{port}");
    let (app, id, _agent) = session_with(
        data.path(),
        project.path(),
        vec![
            call("m1", "mqtt", json!({ "action": "connect", "broker": broker, "topics": ["home/#"] })),
            call(
                "m2",
                "wait_for",
                json!({ "conditions": [{ "kind": "mqtt", "topic": "home/+/temp", "pattern": "^2" }], "timeout_seconds": 10 }),
            ),
            call("m3", "mqtt", json!({ "action": "read", "listen_ms": 300 })),
            call("m4", "mqtt", json!({ "action": "publish", "topic": "home/led", "payload": "on" })),
            call("m5", "mqtt", json!({ "action": "topics" })),
            call("m6", "mqtt", json!({ "action": "connect", "broker": "127.0.0.1:1" })),
            call("m7", "mqtt", json!({ "action": "read" })),
            Reply::text("Done."),
        ],
    )
    .await;
    let mut live = app.subscribe();
    let (results, asked) = run_turn(&app, &id, PermissionDecision::AllowOnce).await;
    assert_eq!(results.len(), 7, "{results:#?}");
    // The live chart got the readings in batches.
    let mut batches = 0;
    while let Ok((_, event)) = live.try_recv() {
        if let Event::MqttData {
            session_id,
            messages,
            ..
        } = event
        {
            assert_eq!(session_id, id);
            assert!(messages.iter().all(|m| !m.sent));
            batches += 1;
        }
    }
    assert!(batches > 2, "{batches} batches");
    assert_eq!(asked.len(), 1, "only publishing asks: {asked:#?}");
    assert!(asked[0]
        .command
        .as_deref()
        .unwrap()
        .contains("Publish to home/led"));

    match &results[0] {
        (
            ToolResult::Mqtt {
                broker: b, note, ..
            },
            false,
        ) => {
            assert_eq!(b, &broker);
            assert!(note.as_deref().unwrap().starts_with("Connected"));
        }
        other => panic!("{other:?}"),
    }
    assert!(
        matches!(&results[1], (ToolResult::Text { text }, false) if text.contains("home/kitchen/temp: 2")),
        "{:?}",
        results[1]
    );
    match &results[2] {
        (
            ToolResult::Mqtt {
                messages, topics, ..
            },
            false,
        ) => {
            assert!(topics.contains(&"home/kitchen/temp".to_string()));
            let m = messages
                .iter()
                .find(|m| m.topic == "home/kitchen/temp")
                .expect("a reading");
            assert_eq!(m.values[0].key, "temp");
            assert!(m.values[0].value > 19.0);
        }
        other => panic!("{other:?}"),
    }
    match &results[3] {
        (ToolResult::Mqtt { messages, .. }, false) => {
            assert!(messages[0].sent && messages[0].payload == "on")
        }
        other => panic!("{other:?}"),
    }
    let led = tokio::time::timeout(Duration::from_secs(5), led_rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(led, "on");
    assert!(
        matches!(&results[4], (ToolResult::Text { text }, false) if text.contains("home/kitchen/temp"))
    );
    // A broker that is not there says so.
    assert!(
        matches!(&results[5], (ToolResult::Text { text }, true) if text.contains("Cannot reach the broker")),
        "{:?}",
        results[5]
    );
    // ...and leaves the link that worked.
    assert!(
        matches!(&results[6], (ToolResult::Mqtt { broker: b, .. }, false) if *b == broker),
        "{:?}",
        results[6]
    );
    assert!(henia_core::mqtt::get(&id).is_some());
    // Archiving the session ends its link.
    ok(
        &app,
        Command::ArchiveSession {
            session_id: id.clone(),
        },
    )
    .await;
    assert!(henia_core::mqtt::get(&id).is_none());
    publishing.abort();
}
