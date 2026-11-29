//! `henia --mcp-bridge` is only the stdio relay an agent runs: it answers on stdout, ends
//! with stdin, and starts nothing of the app. No window, no core, and no knock on a
//! running Henia through `instance.port` (which would bring its window up).

use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

#[test]
fn the_relay_mode_starts_nothing_of_the_app() {
    let data = std::env::temp_dir().join(format!("henia-relay-mode-{}", std::process::id()));
    std::fs::create_dir_all(&data).unwrap();
    // A running Henia on this folder that a normal start would ask to show itself.
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::fs::write(data.join("instance.port"), format!("{port} token")).unwrap();
    listener.set_nonblocking(true).unwrap();

    let mut relay = Command::new(env!("CARGO_BIN_EXE_henia"))
        .arg("--mcp-bridge")
        .env("HENIA_DATA_DIR", &data)
        .env("HENIA_BRIDGE_URL", "http://127.0.0.1:9/mcp")
        .env("HENIA_BRIDGE_TOKEN", "test")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut stdin = relay.stdin.take().unwrap();
    writeln!(stdin, r#"{{"jsonrpc":"2.0","id":1,"method":"ping"}}"#).unwrap();
    stdin.flush().unwrap();
    let mut line = String::new();
    BufReader::new(relay.stdout.take().unwrap())
        .read_line(&mut line)
        .unwrap();
    let answer: serde_json::Value = serde_json::from_str(&line).unwrap();
    assert_eq!(answer["id"], 1, "{line}");
    drop(stdin);

    let started = Instant::now();
    let status = loop {
        if let Some(status) = relay.try_wait().unwrap() {
            break status;
        }
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "the relay outlived stdin"
        );
        std::thread::sleep(Duration::from_millis(50));
    };
    assert!(status.success());
    // Nobody knocked, and the folder is as it was: no lock, no database, no logs.
    assert!(
        listener.accept().is_err(),
        "the relay knocked on the running app"
    );
    let files: Vec<_> = std::fs::read_dir(&data)
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert_eq!(files, vec![std::ffi::OsString::from("instance.port")]);
    assert_eq!(
        std::fs::read_to_string(data.join("instance.port")).unwrap(),
        format!("{port} token")
    );
    let _ = std::fs::remove_dir_all(&data);
}
