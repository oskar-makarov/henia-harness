//! The full circle on a server over ssh: install, an agent's turn, a cut line, work that
//! goes on without this computer, updates, removal. It needs a real sshd, so it runs only
//! with `tests/ssh_space_e2e.sh`, which starts one of an ordinary user with keys made for
//! the test. The user's own ssh settings and servers are never touched.

use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use henia_core::data::DataDir;
use henia_core::office_update::set_package_for_tests;
use henia_core::ssh_space::{set_ssh_for_tests, Stand};
use henia_core::App;
use henia_protocol::{
    Command, Event, PermissionMode, ProviderInput, ProviderKind, ResponseData, Role, RunTarget,
    ServerMessage, Space, SshAction, SshCheck, SshProblem, SshServer,
};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tokio::net::{TcpListener, TcpStream};
use tokio_util::sync::CancellationToken;

/// The line to the server, which the test can cut.
struct Wire {
    port: u16,
    away: Arc<AtomicBool>,
    cut: std::sync::Mutex<CancellationToken>,
}

impl Wire {
    async fn new(to: u16) -> Arc<Self> {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let wire = Arc::new(Self {
            port: listener.local_addr().unwrap().port(),
            away: Default::default(),
            cut: Default::default(),
        });
        let mine = wire.clone();
        tokio::spawn(async move {
            loop {
                let (mut near, _) = listener.accept().await.unwrap();
                if mine.away.load(Ordering::SeqCst) {
                    continue;
                }
                let cut = mine.cut.lock().unwrap().clone();
                tokio::spawn(async move {
                    let mut far = TcpStream::connect(("127.0.0.1", to)).await.unwrap();
                    tokio::select! {
                        _ = tokio::io::copy_bidirectional(&mut near, &mut far) => {}
                        _ = cut.cancelled() => {}
                    }
                });
            }
        });
        wire
    }

    fn take_away(&self) {
        self.away.store(true, Ordering::SeqCst);
        std::mem::take(&mut *self.cut.lock().unwrap()).cancel();
    }

    fn bring_back(&self) {
        self.away.store(false, Ordering::SeqCst);
    }
}

fn sha(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

/// A package as the release script makes it, and its manifest.
fn package(core: &[u8], server: &str, bridge: &str) -> (Vec<u8>, Vec<u8>) {
    let files: BTreeMap<&str, &[u8]> = [
        ("henia-core", core),
        ("office_server.py", server.as_bytes()),
        ("office_bridge.py", bridge.as_bytes()),
    ]
    .into();
    let mut tar = Vec::new();
    for (name, body) in &files {
        let mut header = [0u8; 512];
        let mut put = |at: usize, text: &str| {
            header[at..at + text.len()].copy_from_slice(text.as_bytes());
        };
        put(0, name);
        put(100, "0000700\0");
        put(108, "0000000\0");
        put(116, "0000000\0");
        put(124, &format!("{:011o}\0", body.len()));
        put(136, "00000000000\0");
        put(148, "        ");
        put(156, "0");
        put(257, "ustar\0");
        put(263, "00");
        let sum: u32 = header.iter().map(|b| u32::from(*b)).sum();
        header[148..156].copy_from_slice(format!("{sum:06o}\0 ").as_bytes());
        tar.extend_from_slice(&header);
        tar.extend_from_slice(body);
        tar.resize(tar.len().div_ceil(512) * 512, 0);
    }
    tar.resize(tar.len() + 1024, 0);
    let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    gz.write_all(&tar).unwrap();
    let asset = gz.finish().unwrap();
    let listed: serde_json::Map<String, Value> = files
        .iter()
        .map(|(n, b)| (n.to_string(), json!({ "sha256": sha(b), "size": b.len() })))
        .collect();
    let manifest = json!({
        "schema": 1, "version": env!("CARGO_PKG_VERSION"), "platform": "linux-x86_64",
        "origin": "https://updates.henia.site", "asset_sha256": sha(&asset),
        "asset_size": asset.len(), "files": listed,
        "compatibility": { "allowed_old_core_sha256": [sha(core)], "schema_policy": "unchanged" },
    });
    (manifest.to_string().into_bytes(), asset)
}

struct Bench {
    app: Arc<App>,
    events: tokio::sync::broadcast::Receiver<(String, Event)>,
    data: tempfile::TempDir,
    space: String,
    channel: String,
    next: u32,
}

fn open(data: &Path) -> Arc<App> {
    App::open(&DataDir {
        path: data.to_path_buf(),
        portable: true,
    })
    .unwrap()
}

impl Bench {
    async fn check(&self, host: &str) -> SshCheck {
        let host = host.to_string();
        match self
            .app
            .handle(Command::CheckSshHost { host })
            .await
            .unwrap()
        {
            ResponseData::SshCheck { check } => check,
            _ => unreachable!(),
        }
    }

    async fn act(&self, action: SshAction) -> Result<(SshServer, Space), String> {
        let command = Command::SshServer {
            space_id: self.space.clone(),
            action,
        };
        match self.app.handle(command).await? {
            ResponseData::SshServer { server, space } => Ok((server, space)),
            _ => unreachable!(),
        }
    }

    async fn connect(&mut self) -> Result<(), String> {
        self.channel = format!("00000000-0000-4000-8000-{:012}", self.next);
        self.next += 1;
        self.app
            .handle(Command::OpenSpaceRuntime {
                space_id: self.space.clone(),
                connection_id: self.channel.clone(),
            })
            .await
            .map(|_| ())
    }

    /// A command to the core on the server and its answer.
    async fn ask(&mut self, command: Command) -> ResponseData {
        self.next += 1;
        let id = self.next;
        let data = json!({ "id": id, "command": command }).to_string();
        self.app
            .handle(Command::SpaceCoreSend {
                space_id: self.space.clone(),
                connection_id: self.channel.clone(),
                data,
            })
            .await
            .unwrap();
        loop {
            if let ServerMessage::Response {
                id: got,
                result,
                error,
            } = self.message().await
            {
                if got == id {
                    return result.unwrap_or_else(|| panic!("{error:?}"));
                }
            }
        }
    }

    async fn event(&mut self) -> Event {
        tokio::time::timeout(Duration::from_secs(60), self.events.recv())
            .await
            .expect("timed out")
            .unwrap()
            .1
    }

    async fn message(&mut self) -> ServerMessage {
        loop {
            match self.event().await {
                Event::SpaceCoreMessage {
                    connection_id,
                    data,
                    ..
                } if connection_id == self.channel => return serde_json::from_str(&data).unwrap(),
                Event::SpaceCoreClosed {
                    connection_id,
                    code,
                    ..
                } if connection_id == self.channel => panic!("closed: {code}"),
                _ => {}
            }
        }
    }

    async fn closed(&mut self) -> u32 {
        loop {
            if let Event::SpaceCoreClosed {
                connection_id,
                code,
                ..
            } = self.event().await
            {
                if connection_id == self.channel {
                    return code;
                }
            }
        }
    }

    async fn turn_ends(&mut self) {
        loop {
            if let ServerMessage::Event { event, .. } = self.message().await {
                if matches!(*event, Event::TurnFinished { .. }) {
                    return;
                }
            }
        }
    }

    async fn say(&mut self, session: &str, text: &str) {
        let command = Command::SendMessage {
            session_id: session.into(),
            text: text.into(),
            delivery: Default::default(),
        };
        self.ask(command).await;
    }

    async fn answers(&mut self, session: &str) -> Vec<String> {
        let command = Command::GetSession {
            session_id: session.into(),
        };
        let ResponseData::Session { session } = self.ask(command).await else {
            panic!("expected a session")
        };
        session
            .messages
            .into_iter()
            .filter(|m| m.role == Role::Assistant)
            .map(|m| m.text)
            .collect()
    }
}

fn need(name: &str) -> String {
    std::env::var(name).unwrap_or_else(|_| panic!("{name} is not set"))
}

#[tokio::test(flavor = "multi_thread")]
async fn the_full_circle_on_a_server() {
    if std::env::var_os("HENIA_TEST_SSHD_PORT").is_none() {
        eprintln!("skipped: run tests/ssh_space_e2e.sh");
        return;
    }
    let sshd: u16 = need("HENIA_TEST_SSHD_PORT").parse().unwrap();
    let model = need("HENIA_TEST_MODEL_URL");
    let host_key = need("HENIA_TEST_SSH_HOST_KEY");
    let core = std::fs::read(need("HENIA_TEST_LINUX_CORE")).unwrap();
    let wire = Wire::new(sshd).await;

    // Settings of the test's own, with a name for every kind of trouble.
    let dir = tempfile::tempdir().unwrap();
    let file = |name: &str| {
        dir.path()
            .join(name)
            .display()
            .to_string()
            .replace('\\', "/")
    };
    let key = file("key");
    std::fs::copy(need("HENIA_TEST_SSH_KEY"), &key).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&key, std::fs::Permissions::from_mode(0o600)).unwrap();
    }
    // ssh takes only a key that nobody else may read: the copy made for this test.
    #[cfg(windows)]
    {
        let me = std::env::var("USERNAME").unwrap();
        let done = std::process::Command::new("icacls")
            .args([&key, "/inheritance:r", "/grant:r", &format!("{me}:F")])
            .output()
            .unwrap();
        assert!(done.status.success(), "{done:?}");
    }
    std::fs::write(file("known"), format!("box {host_key}\n")).unwrap();
    std::fs::write(file("none"), "").unwrap();
    let other = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";
    std::fs::write(file("other"), format!("box {other}\n")).unwrap();
    let mut config = String::new();
    for (name, known, port, key) in [
        ("box", "known", wire.port, key.as_str()),
        ("fresh", "none", wire.port, &key),
        ("changed", "other", wire.port, &key),
        ("nokey", "known", wire.port, "/no/such/key"),
        ("closed", "known", 1, &key),
    ] {
        config.push_str(&format!(
            "Host {name}\n HostName 127.0.0.1\n Port {port}\n User tester\n HostKeyAlias box\n IdentityFile \"{key}\"\n IdentitiesOnly yes\n IdentityAgent none\n UserKnownHostsFile \"{}\"\n GlobalKnownHostsFile \"{}\"\n",
            file(known), file("none")
        ));
    }
    // A port the user's settings forward and another program holds already.
    let taken = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let held = taken.local_addr().unwrap().port();
    // Settings of a user that would turn the checks off or run something change nothing.
    config.push_str(&format!(
        "Host *\n LocalForward 127.0.0.1:{held} 127.0.0.1:9\n StrictHostKeyChecking no\n PermitLocalCommand yes\n LocalCommand echo x > \"{}\"\n RemoteCommand false\n",
        file("ran")
    ));
    std::fs::write(file("config"), config).unwrap();
    set_ssh_for_tests(Stand {
        program: PathBuf::from(need("HENIA_TEST_SSH")),
        args: vec!["-F".into(), file("config")],
        config: file("config").into(),
    });

    let data = tempfile::tempdir().unwrap();
    let app = open(data.path());
    let mut b = Bench {
        events: app.subscribe(),
        app,
        data,
        space: String::new(),
        channel: String::new(),
        next: 1,
    };

    // ---------- Looking
    let ResponseData::SshHosts { hosts } = b.app.handle(Command::ListSshHosts).await.unwrap()
    else {
        unreachable!()
    };
    assert_eq!(hosts, ["box", "fresh", "changed", "nokey", "closed"]);
    let fresh = b.check("fresh").await;
    assert_eq!(fresh.problem, Some(SshProblem::UnknownKey), "{fresh:?}");
    assert!(fresh.fingerprint.unwrap().contains("SHA256:"));
    assert_eq!(std::fs::read_to_string(file("none")).unwrap(), "");
    let changed = b.check("changed").await;
    assert_eq!(changed.problem, Some(SshProblem::ChangedKey), "{changed:?}");
    assert_eq!(b.check("nokey").await.problem, Some(SshProblem::Auth));
    assert_eq!(
        b.check("closed").await.problem,
        Some(SshProblem::Unreachable)
    );
    let evil = format!("-oProxyCommand=touch {}", file("ran"));
    assert_eq!(b.check(&evil).await.problem, Some(SshProblem::BadHost));
    let found = b.check("box").await;
    assert_eq!(found.problem, None, "{found:?}");
    assert_eq!(found.installed, None);
    assert!(found.system.unwrap().contains("x86_64"));
    assert!(!Path::new(&file("ran")).exists(), "a local command ran");

    // ---------- Installing
    let space = |url: &str| Space {
        id: String::new(),
        name: "My server".into(),
        adapter: "ssh".into(),
        url: url.into(),
        projects: vec![],
        engines: vec![],
        connected: false,
        error: None,
        policy: Default::default(),
        runtime_url: None,
    };
    let bad = Command::SaveSpace {
        space: space("ssh://-oProxyCommand=x"),
    };
    assert!(b.app.handle(bad).await.is_err());
    let save = Command::SaveSpace {
        space: space("box"),
    };
    let ResponseData::Space { space: saved } = b.app.handle(save).await.unwrap() else {
        unreachable!()
    };
    assert_eq!(saved.url, "ssh://box");
    b.space = saved.id;
    assert!(b
        .connect()
        .await
        .unwrap_err()
        .contains("not installed on this server"));

    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let read = |name: &str| {
        std::fs::read_to_string(source.join(name))
            .unwrap()
            .replace("\r\n", "\n")
    };
    let (server, bridge) = (read("office_server.py"), read("office_bridge.py"));
    let (manifest, asset) = package(&core, &server, &bridge);
    let mut damaged = asset.clone();
    let middle = damaged.len() / 2;
    damaged[middle] ^= 1;
    set_package_for_tests(&manifest, damaged).unwrap();
    assert!(b
        .act(SshAction::Install)
        .await
        .unwrap_err()
        .contains("does not match its signature"));
    set_package_for_tests(&manifest, asset).unwrap();
    let (state, _) = b.act(SshAction::Install).await.unwrap();
    assert!(state.running && !state.busy, "{state:?}");
    assert_eq!(state.installed.as_deref(), Some(env!("CARGO_PKG_VERSION")));
    assert!(state.found.iter().any(|p| p.ends_with("/shop")));
    let twice = b.act(SshAction::Install).await.unwrap_err();
    assert!(twice.contains("already"), "{twice}");

    for bad in ["/etc", "../..", "~", "nowhere", "~/.henia-server", "a\nb"] {
        let path = bad.to_string();
        assert!(
            b.act(SshAction::AddProject { path }).await.is_err(),
            "{bad}"
        );
    }
    let path = "~/shop".to_string();
    let (_, space) = b.act(SshAction::AddProject { path }).await.unwrap();
    let project = space.projects[0].path.clone();
    assert!(project.ends_with("/shop"));

    // ---------- An agent's turn on the server
    let connect = Command::ConnectSpaceRuntime {
        space_id: b.space.clone(),
        url: String::new(),
        token: String::new(),
        restart: false,
    };
    let ResponseData::Space { space } = b.app.handle(connect).await.unwrap() else {
        unreachable!()
    };
    assert!(space.connected);
    b.connect().await.unwrap();
    b.ask(Command::SaveProvider {
        provider: ProviderInput {
            id: Some("main".into()),
            name: "Test".into(),
            kind: ProviderKind::OpenaiCompatible,
            base_url: model,
            api_key: None,
            role: Default::default(),
        },
    })
    .await;
    let created = b
        .ask(Command::CreateSession {
            group_id: None,
            project_path: project.clone(),
            agent_id: None,
            parent_id: None,
            target: Some(RunTarget::Henia {
                provider_id: "main".into(),
                model: "m".into(),
            }),
        })
        .await;
    let ResponseData::Session { session } = created else {
        panic!("expected a session")
    };
    let session = session.info.id;
    b.ask(Command::SetPermissionMode {
        session_id: session.clone(),
        mode: PermissionMode::Plan,
    })
    .await;
    b.say(&session, "Hello").await;
    b.turn_ends().await;
    assert_eq!(b.answers(&session).await, ["Answer number 1 done."]);
    let files = Command::SpaceFiles {
        space_id: b.space.clone(),
        project_path: project.clone(),
        path: "readme.txt".into(),
        read: true,
    };
    let ResponseData::SpaceFiles { data } = b.app.handle(files).await.unwrap() else {
        unreachable!()
    };
    assert!(data.contains("a shop"), "{data}");

    // ---------- The line is cut while a turn goes on; the laptop wakes up without a network
    b.say(&session, "slow").await;
    wire.take_away();
    assert_eq!(b.closed().await, 1006, "the interface connects again");
    let back = wire.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(3)).await;
        back.bring_back();
    });
    b.connect().await.unwrap();
    // The turn went on by itself.
    for _ in 0..60 {
        if b.answers(&session).await.len() == 2 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    assert!(b.answers(&session).await[1].ends_with("done."));

    // ---------- This computer is off while the server works
    b.say(&session, "slow again").await;
    let (busy, _) = b.act(SshAction::Stop { force: false }).await.unwrap();
    assert!(busy.busy && busy.running, "a turn is not cut off unasked");
    b.app.close().await;
    tokio::time::sleep(Duration::from_secs(12)).await;
    b.app = open(b.data.path());
    b.events = b.app.subscribe();
    b.connect().await.unwrap();
    let answers = b.answers(&session).await;
    assert_eq!(answers.len(), 3, "{answers:?}");
    assert!(answers[2].ends_with("done."));

    // ---------- Stopped, as after a restart of the server: connecting starts it
    let (stopped, _) = b.act(SshAction::Stop { force: false }).await.unwrap();
    assert!(!stopped.running && !stopped.busy);
    assert_eq!(b.closed().await, 1000, "the interface leaves it stopped");
    b.connect().await.unwrap();
    assert_eq!(b.answers(&session).await.len(), 3);

    // ---------- Updates: a good one, then one that does not start
    let (manifest, asset) = package(&core, &format!("{server}\n# next\n"), &bridge);
    set_package_for_tests(&manifest, asset).unwrap();
    let (updated, _) = b.act(SshAction::Update { force: false }).await.unwrap();
    assert!(updated.running, "{updated:?}");
    b.connect().await.unwrap();
    assert_eq!(b.answers(&session).await.len(), 3, "sessions stay");
    let (manifest, asset) = package(&core, "raise SystemExit(3)\n", &bridge);
    set_package_for_tests(&manifest, asset).unwrap();
    let failed = b.act(SshAction::Update { force: false }).await.unwrap_err();
    assert!(failed.contains("old one is back"), "{failed}");
    b.connect().await.unwrap();
    assert_eq!(b.answers(&session).await.len(), 3);

    // ---------- Removing
    let (shown, _) = b.act(SshAction::Preview).await.unwrap();
    let removal = shown.removal.unwrap();
    assert!(removal.path.ends_with("/.henia-server"), "{removal:?}");
    assert!(removal.sessions == 1 && removal.size_mb > 1);
    assert!(shown.running, "looking removes nothing");
    let (gone, space) = b.act(SshAction::Remove).await.unwrap();
    assert!(gone.installed.is_none() && !gone.running);
    assert_eq!(space.runtime_url, None);
    assert!(gone.found.contains(&project), "projects stay");
    assert!(b.act(SshAction::Remove).await.is_err());
    assert_eq!(b.check("box").await.installed, None);
    b.app.close().await;
}
