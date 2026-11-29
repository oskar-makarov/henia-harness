//! Rules, the project card, knowledge, styles, the task scope and hooks in the agent loop,
//! against a scripted provider and a temporary project folder.

use std::fs;
use std::sync::Arc;
use std::time::Duration;

use henia_core::data::DataDir;
use henia_core::App;
use henia_protocol::{
    Command, Event, Hook, HookEvent, KnowledgeItem, KnowledgeMode, PermissionDecision,
    PermissionKind, PermissionMode, PermissionRequest, ProjectCard, ProjectKnowledge,
    ProviderInput, ProviderKind, ResponseData, StyleSettings, TaskScope, ToolResult, TurnEnd,
};
use henia_provider::mock::{MockServer, Reply};
use serde_json::{json, Value};
use tempfile::TempDir;
use tokio::sync::broadcast::Receiver;

struct Harness {
    app: Arc<App>,
    events: Receiver<(String, Event)>,
    seen: Vec<Event>,
    mock: MockServer,
    session: String,
    project: TempDir,
    _data: TempDir,
}

fn call(id: &str, name: &str, arguments: Value) -> Reply {
    Reply::tool_calls(&[(id, name, &arguments.to_string())])
}

async fn request(app: &App, command: Command) -> ResponseData {
    app.handle(command).await.expect("command failed")
}

impl Harness {
    /// The project gets its files before the session starts.
    async fn new(mode: PermissionMode, replies: Vec<Reply>, files: &[(&str, &str)]) -> Self {
        // The user's own global rule files stay out of these tests.
        // An empty folder of the build's own, reused: one kept in a static would never be
        // removed from the temp folder.
        let home = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("project_rules-home");
        fs::create_dir_all(&home).unwrap();
        std::env::set_var("HENIA_IMPORT_HOME", &home);
        let mock = MockServer::start(replies).await;
        let data = tempfile::tempdir().unwrap();
        let project = tempfile::tempdir().unwrap();
        for (name, text) in files {
            let path = project.path().join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }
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
            api_key: Some("sk-test-0123456789".into()),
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
        for command in [
            Command::SetModel {
                session_id: session.clone(),
                provider_id: provider.id,
                model: "mock-model".into(),
            },
            Command::SetPermissionMode {
                session_id: session.clone(),
                mode,
            },
        ] {
            request(&app, command).await;
        }
        Self {
            app,
            events,
            seen: Vec::new(),
            mock,
            session,
            project,
            _data: data,
        }
    }

    fn path(&self) -> String {
        self.project.path().to_string_lossy().into_owned()
    }

    async fn send(&self, text: &str) {
        let command = Command::SendMessage {
            delivery: None,
            session_id: self.session.clone(),
            text: text.into(),
        };
        request(&self.app, command).await;
    }

    async fn until(&mut self, wanted: impl Fn(&Event) -> bool) -> Event {
        loop {
            let (session, event) =
                tokio::time::timeout(Duration::from_secs(120), self.events.recv())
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

    async fn turn_end(&mut self) -> TurnEnd {
        match self
            .until(|e| matches!(e, Event::TurnFinished { .. }))
            .await
        {
            Event::TurnFinished { reason, .. } => reason,
            _ => unreachable!(),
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
        let command = Command::ResolvePermission {
            session_id: self.session.clone(),
            request_id: ask.request_id.clone(),
            decision,
        };
        request(&self.app, command).await;
    }

    fn results(&self) -> Vec<(ToolResult, bool)> {
        self.seen
            .iter()
            .filter_map(|event| match event {
                Event::ToolCallFinished {
                    result, is_error, ..
                } => Some((result.clone(), *is_error)),
                _ => None,
            })
            .collect()
    }

    fn system(&self, n: usize) -> String {
        self.mock.requests()[n].body["messages"][0]["content"]
            .as_str()
            .unwrap()
            .to_string()
    }

    async fn scope(&self) -> Option<TaskScope> {
        match request(
            &self.app,
            Command::GetSession {
                session_id: self.session.clone(),
            },
        )
        .await
        {
            ResponseData::Session { session } => session.info.scope,
            _ => unreachable!(),
        }
    }
}

fn text_of(result: &ToolResult) -> String {
    match result {
        ToolResult::Text { text } | ToolResult::File { text, .. } => text.clone(),
        ToolResult::Diff { diff, .. } => diff.clone(),
        ToolResult::Command { output, .. } => output.clone(),
        other => format!("{other:?}"),
    }
}

fn hook(event: HookEvent, command: &str) -> Hook {
    Hook {
        event,
        command: command.into(),
        timeout_secs: 120,
        matcher: None,
        enabled: true,
    }
}

#[tokio::test]
async fn rules_card_knowledge_and_style_reach_the_prompt() {
    let replies = vec![
        call("c1", "read_file", json!({ "path": "src/app.ts" })),
        Reply::text("Done."),
    ];
    let files = [
        ("AGENTS.md", "Use tabs."),
        ("CLAUDE.md", "Use tabs.\n"),
        (
            ".cursor/rules/ts.mdc",
            "---\nglobs: src/**/*.ts\n---\nPrefer const.",
        ),
        (".github/copilot-instructions.md", "Copilot says hi."),
        ("src/app.ts", "let x = 1;\n"),
        ("docs/spec.md", "The spec."),
    ];
    let mut h = Harness::new(PermissionMode::Ask, replies, &files).await;
    let project = h.path();
    let card = ProjectCard {
        description: "A test project.".into(),
        decisions: vec!["Keep it small.".into()],
        confirmed: true,
        ..Default::default()
    };
    request(
        &h.app,
        Command::SaveProjectCard {
            project_path: project.clone(),
            card,
        },
    )
    .await;
    let knowledge = ProjectKnowledge {
        items: vec![KnowledgeItem {
            path: "docs/spec.md".into(),
            mode: KnowledgeMode::Pinned,
        }],
        token_limit: 1000,
    };
    request(
        &h.app,
        Command::SetKnowledge {
            project_path: project.clone(),
            knowledge,
        },
    )
    .await;
    request(
        &h.app,
        Command::SetStyles {
            settings: StyleSettings {
                default: Some("concise".into()),
                custom: vec![],
            },
        },
    )
    .await;

    h.send("Look at the app.").await;
    assert_eq!(h.turn_end().await, TurnEnd::Finished);

    let system = h.system(0);
    assert_eq!(
        system.matches("Use tabs.").count(),
        1,
        "the same text twice goes once"
    );
    assert!(system.contains("Copilot says hi."));
    assert!(system.contains("- .cursor/rules/ts.mdc: files src/**/*.ts"));
    assert!(
        !system.contains("Prefer const."),
        "a glob rule waits for its file"
    );
    assert!(system.contains("# Project card\n\nA test project.\n\nDecisions:\n- Keep it small."));
    assert!(system.contains("## docs/spec.md\n\nThe spec."));
    assert!(system.contains("# Response style\n\nAnswer briefly."));
    // The glob rule came with the read of a matching file.
    let read = text_of(&h.results()[0].0);
    assert!(
        read.contains("[Project rule .cursor/rules/ts.mdc applies to this file]\nPrefer const."),
        "{read}"
    );

    // A session may pick no style.
    request(
        &h.app,
        Command::SetSessionStyle {
            session_id: h.session.clone(),
            style: Some("none".into()),
        },
    )
    .await;
    let ResponseData::SystemPrompt { prompt } = request(
        &h.app,
        Command::GetSystemPrompt {
            session_id: h.session.clone(),
        },
    )
    .await
    else {
        panic!()
    };
    assert!(!prompt.text.contains("# Response style"));

    let ResponseData::Rules { rules } = request(
        &h.app,
        Command::ListRules {
            project_path: project,
        },
    )
    .await
    else {
        panic!()
    };
    let claude = rules.iter().find(|r| r.display == "CLAUDE.md").unwrap();
    assert_eq!(claude.skipped.as_deref(), Some("duplicate:AGENTS.md"));
}

#[tokio::test]
async fn an_edit_outside_the_scope_asks_even_with_full_access() {
    let replies = vec![
        call(
            "c1",
            "write_file",
            json!({ "path": "src/a.txt", "content": "in scope\n" }),
        ),
        call(
            "c2",
            "write_file",
            json!({ "path": "docs/b.txt", "content": "outside\n" }),
        ),
        call(
            "c3",
            "write_file",
            json!({ "path": "docs/c.txt", "content": "outside again\n" }),
        ),
        call(
            "c4",
            "write_file",
            json!({ "path": "other/d.txt", "content": "refused\n" }),
        ),
        Reply::text("Done."),
    ];
    let mut h = Harness::new(PermissionMode::FullAccess, replies, &[("src/.keep", "")]).await;
    let scope = TaskScope {
        globs: vec!["src/**".into()],
        max_changed_lines: Some(100),
        changed_lines: 0,
    };
    request(
        &h.app,
        Command::SetSessionScope {
            session_id: h.session.clone(),
            scope: Some(scope),
        },
    )
    .await;
    h.send("Write the files.").await;

    // Outside: asked; "widen" adds the folder, so the next file there goes without asking.
    let ask = h.permission().await;
    assert_eq!(ask.kind, PermissionKind::Scope);
    assert_eq!(ask.path.as_deref(), Some("docs/b.txt"));
    let breach = ask.scope.clone().unwrap();
    assert!(breach.outside && breach.lines == 1 && breach.used == 1);
    h.resolve(&ask, PermissionDecision::AllowAlways { prefix: None })
        .await;
    let ask = h.permission().await;
    assert_eq!(ask.path.as_deref(), Some("other/d.txt"));
    h.resolve(&ask, PermissionDecision::Deny).await;
    assert_eq!(h.turn_end().await, TurnEnd::Finished);

    let results = h.results();
    assert!(!results[0].1 && !results[1].1 && !results[2].1);
    assert!(results[3].1 && text_of(&results[3].0).contains("task scope"));
    assert!(!h.project.path().join("other/d.txt").exists());
    let scope = h.scope().await.unwrap();
    assert_eq!(scope.globs, ["src/**", "docs/**"]);
    assert_eq!(scope.changed_lines, 3);
}

#[tokio::test]
async fn the_line_limit_asks_once_it_would_be_passed() {
    let replies = vec![
        call(
            "c1",
            "write_file",
            json!({ "path": "a.txt", "content": "1\n2\n3\n" }),
        ),
        call(
            "c2",
            "write_file",
            json!({ "path": "b.txt", "content": "4\n5\n" }),
        ),
        Reply::text("Done."),
    ];
    let mut h = Harness::new(PermissionMode::AcceptEdits, replies, &[]).await;
    let scope = TaskScope {
        globs: vec![],
        max_changed_lines: Some(4),
        changed_lines: 0,
    };
    request(
        &h.app,
        Command::SetSessionScope {
            session_id: h.session.clone(),
            scope: Some(scope),
        },
    )
    .await;
    h.send("Write.").await;
    let ask = h.permission().await;
    assert_eq!(ask.kind, PermissionKind::Scope);
    let breach = ask.scope.clone().unwrap();
    assert_eq!(
        (breach.outside, breach.lines, breach.used, breach.limit),
        (false, 2, 3, Some(4))
    );
    h.resolve(&ask, PermissionDecision::AllowOnce).await;
    assert_eq!(h.turn_end().await, TurnEnd::Finished);
    let scope = h.scope().await.unwrap();
    assert_eq!(
        (scope.changed_lines, scope.max_changed_lines),
        (5, Some(4)),
        "allow once keeps the limit"
    );
}

#[tokio::test]
async fn hooks_block_report_and_keep_the_turn_going() {
    let fail = if cfg!(windows) {
        "Write-Host 'no shell today'; exit 2"
    } else {
        "echo 'no shell today'; exit 2"
    };
    let after = if cfg!(windows) {
        "Write-Host ('formatted ' + $env:HENIA_FILE)"
    } else {
        "echo \"formatted $HENIA_FILE\""
    };
    // The end-of-turn hook fails until the agent wrote done.txt.
    let tests = if cfg!(windows) {
        "if (Test-Path done.txt) { exit 0 } else { Write-Host 'tests failed: done.txt missing'; exit 1 }"
    } else {
        "if [ -f done.txt ]; then exit 0; else echo 'tests failed: done.txt missing'; exit 1; fi"
    };
    let replies = vec![
        call("c1", "shell", json!({ "command": "echo hi" })),
        call(
            "c2",
            "write_file",
            json!({ "path": "a.txt", "content": "x\n" }),
        ),
        Reply::text("Finished, I think."),
        call(
            "c3",
            "write_file",
            json!({ "path": "done.txt", "content": "ok\n" }),
        ),
        Reply::text("Now it is done."),
    ];
    let mut h = Harness::new(PermissionMode::FullAccess, replies, &[]).await;
    let mut before = hook(HookEvent::BeforeTool, fail);
    before.matcher = Some("shell".into());
    let hooks = vec![
        before,
        hook(HookEvent::AfterEdit, after),
        hook(HookEvent::TurnEnd, tests),
    ];
    request(
        &h.app,
        Command::SaveHooks {
            project_path: h.path(),
            hooks,
        },
    )
    .await;
    h.send("Go.").await;
    assert_eq!(h.turn_end().await, TurnEnd::Finished);

    let results = h.results();
    assert!(results[0].1, "the shell call was refused");
    assert!(text_of(&results[0].0).contains("no shell today"));
    let edit = text_of(&results[1].0);
    assert!(edit.contains("formatted a.txt"), "{edit}");
    // The failing end-of-turn hook went back to the agent as a message and the turn went on.
    let requests = h.mock.requests();
    assert_eq!(requests.len(), 5);
    let messages = requests[3].body["messages"].as_array().unwrap().clone();
    let last = messages.last().unwrap()["content"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(last.contains("tests failed: done.txt missing"), "{last}");
    let ran: Vec<(HookEvent, bool)> = h
        .seen
        .iter()
        .filter_map(|e| match e {
            Event::HookRan { event, blocked, .. } => Some((*event, *blocked)),
            _ => None,
        })
        .collect();
    let (before, edit, end) = (
        HookEvent::BeforeTool,
        HookEvent::AfterEdit,
        HookEvent::TurnEnd,
    );
    assert_eq!(
        ran,
        [
            (before, true),
            (edit, false),
            (end, false),
            (edit, false),
            (end, false)
        ]
    );
}

#[tokio::test]
async fn project_file_hooks_wait_for_trust() {
    let block = "exit 1";
    let file = json!({ "hooks": [{ "event": "before_tool", "command": block }] }).to_string();
    let replies = vec![
        call("c1", "read_file", json!({ "path": "x.txt" })),
        Reply::text("One."),
        call("c2", "read_file", json!({ "path": "x.txt" })),
        Reply::text("Two."),
    ];
    let mut h = Harness::new(
        PermissionMode::Ask,
        replies,
        &[(".henia/hooks.json", &file), ("x.txt", "x")],
    )
    .await;
    h.send("Read.").await;
    h.turn_end().await;
    assert!(
        !h.results()[0].1,
        "not trusted: the file's hook does not run"
    );

    let ResponseData::Hooks { hooks } = request(
        &h.app,
        Command::GetHooks {
            project_path: h.path(),
        },
    )
    .await
    else {
        panic!()
    };
    let hash = hooks.file_hash;
    let ResponseData::Hooks { hooks } = request(
        &h.app,
        Command::TrustProjectHooks {
            project_path: h.path(),
            trusted: true,
            hash,
        },
    )
    .await
    else {
        panic!()
    };
    assert!(hooks.trusted && hooks.file.len() == 1);
    h.send("Read again.").await;
    h.turn_end().await;
    assert!(h.results()[1].1, "trusted: the hook refuses the call");
}

#[tokio::test]
async fn the_agent_proposes_a_decision_and_one_command_adds_it() {
    let replies = vec![
        call(
            "c1",
            "propose_decision",
            json!({ "text": "Use SQLite for state." }),
        ),
        Reply::text("Proposed."),
    ];
    let mut h = Harness::new(
        PermissionMode::Ask,
        replies,
        &[("AGENTS.md", "- Use tabs.\n")],
    )
    .await;
    h.send("Decide.").await;
    h.turn_end().await;
    assert!(!h.results()[0].1);
    let project = h.path();
    let ResponseData::ProjectCard { card, draft } = request(
        &h.app,
        Command::GetProjectCard {
            project_path: project.clone(),
        },
    )
    .await
    else {
        panic!()
    };
    assert!(card.is_none());
    assert_eq!(draft.unwrap().conventions, ["Use tabs."]);
    let ResponseData::ProjectCard { card, .. } = request(
        &h.app,
        Command::AddCardDecision {
            project_path: project,
            text: "Use SQLite for state.".into(),
        },
    )
    .await
    else {
        panic!()
    };
    let card = card.unwrap();
    assert_eq!(card.decisions, ["Use SQLite for state."]);
    assert!(
        !card.confirmed,
        "a card made by a click still waits for the user"
    );
}

#[tokio::test]
async fn allowing_past_the_scope_never_skips_the_ordinary_check() {
    let replies = vec![
        call(
            "c1",
            "write_file",
            json!({ "path": "docs/a.txt", "content": "a\n" }),
        ),
        call(
            "c2",
            "write_file",
            json!({ "path": ".git/hooks/pre-commit", "content": "x\n" }),
        ),
        Reply::text("Done."),
    ];
    let mut h = Harness::new(
        PermissionMode::Ask,
        replies,
        &[(".git/HEAD", "ref: refs/heads/main\n")],
    )
    .await;
    let scope = TaskScope {
        globs: vec!["src/**".into()],
        max_changed_lines: None,
        changed_lines: 0,
    };
    request(
        &h.app,
        Command::SetSessionScope {
            session_id: h.session.clone(),
            scope: Some(scope),
        },
    )
    .await;
    h.send("Write.").await;
    // An ordinary file: one question about the scope is enough.
    let ask = h.permission().await;
    assert_eq!(ask.kind, PermissionKind::Scope);
    h.resolve(&ask, PermissionDecision::AllowOnce).await;
    // A sensitive file: the scope answer does not stand in for the edit question.
    let ask = h.permission().await;
    assert_eq!(ask.kind, PermissionKind::Scope);
    h.resolve(&ask, PermissionDecision::AllowOnce).await;
    let ask = h.permission().await;
    assert_eq!(
        (ask.kind, ask.path.as_deref()),
        (PermissionKind::Edit, Some(".git/hooks/pre-commit"))
    );
    h.resolve(&ask, PermissionDecision::Deny).await;
    assert_eq!(h.turn_end().await, TurnEnd::Finished);
    assert!(h.project.path().join("docs/a.txt").exists());
    assert!(!h.project.path().join(".git/hooks/pre-commit").exists());
}

#[tokio::test]
async fn stop_ends_a_turn_held_by_a_slow_hook() {
    let sleep = if cfg!(windows) {
        "Start-Sleep -Seconds 60"
    } else {
        "sleep 60"
    };
    let mut h = Harness::new(PermissionMode::Ask, vec![Reply::text("Done.")], &[]).await;
    request(
        &h.app,
        Command::SaveHooks {
            project_path: h.path(),
            hooks: vec![hook(HookEvent::TurnEnd, sleep)],
        },
    )
    .await;
    h.send("Go.").await;
    // The answer is in; the turn now waits for its end-of-turn hook.
    h.until(|e| matches!(e, Event::MessageStarted { .. })).await;
    tokio::time::sleep(Duration::from_millis(1500)).await;
    let started = std::time::Instant::now();
    request(
        &h.app,
        Command::Stop {
            session_id: h.session.clone(),
        },
    )
    .await;
    assert_eq!(h.turn_end().await, TurnEnd::Stopped);
    assert!(started.elapsed() < Duration::from_secs(20));
}
