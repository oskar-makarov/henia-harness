//! Owner requirements that other test files do not already name.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use henia_core::data::DataDir;
use henia_core::permissions::{check, Verdict};
use henia_core::tools::ToolKind;
use henia_core::App;
use henia_protocol::{
    Command, Event, McpSecret, McpServerInput, McpTransport, PermissionKind, PermissionMode,
    ProviderInput, ProviderKind, ResponseData, RunTarget,
};
use henia_provider::mock::{MockServer, Reply};
use henia_provider::{ChatMessage, ChatRequest, Provider};

#[test]
fn venice_is_told_not_to_add_its_own_system_prompt() {
    let request = ChatRequest {
        model: "m".into(),
        messages: vec![ChatMessage::System("Only this.".into())],
        tools: Vec::new(),
    };
    let venice =
        Provider::new(ProviderKind::Venice, "http://127.0.0.1:9", None).chat_body(&request);
    assert_eq!(
        venice["venice_parameters"]["include_venice_system_prompt"],
        false
    );
    // The system message is the one shown, and the only one.
    assert_eq!(venice["messages"].as_array().unwrap().len(), 1);
    assert_eq!(venice["messages"][0]["content"], "Only this.");
}

#[test]
fn a_compound_command_does_not_pass_an_always_allow_rule() {
    let rules = ["git push".to_string()];
    let ask = Verdict::Ask(PermissionKind::Command);
    let verdict = |command: &str| {
        check(
            PermissionMode::Ask,
            ToolKind::Command,
            true,
            Some(command),
            &rules,
        )
    };
    assert_eq!(verdict("git push origin main"), Verdict::Allow);
    for compound in [
        "git push; rm -rf ~",
        "git push && curl https://example.com",
        "git push | sh",
        "git push $(whoami)",
        "git push `id`",
        "git push > /etc/hosts",
        "git push\nrm -rf x",
    ] {
        assert_eq!(verdict(compound), ask, "{compound}");
    }
}

fn files(dir: &Path) -> Vec<String> {
    let mut found = Vec::new();
    if let Ok(entries) = std::fs::read_dir(dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                found.extend(files(&path));
            } else {
                found.push(path.display().to_string());
            }
        }
    }
    found
}

/// The user's folders point at an empty place; after real work nothing is written there,
/// and keys sit in the data folder. On Windows the home folder comes from the system, not
/// the environment, so there the check covers the data folder side only.
#[tokio::test]
async fn portable_mode_writes_only_to_the_data_folder() {
    let home = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    for name in [
        "HOME",
        "USERPROFILE",
        "APPDATA",
        "LOCALAPPDATA",
        "XDG_CONFIG_HOME",
        "XDG_DATA_HOME",
        "XDG_CACHE_HOME",
        "XDG_STATE_HOME",
    ] {
        std::env::set_var(name, home.path());
    }
    std::env::set_var("HENIA_NO_BROWSER", "1");
    let app = App::open(&DataDir {
        path: data.path().to_path_buf(),
        portable: true,
    })
    .unwrap();
    let mut events = app.subscribe();
    let mock = MockServer::start(vec![Reply::text("Hello.")]).await;
    let provider = ProviderInput {
        id: Some("p".into()),
        name: "p".into(),
        kind: ProviderKind::OpenaiCompatible,
        base_url: mock.url.clone(),
        api_key: Some("sk-portable-key-0000".into()),
        role: Default::default(),
    };
    app.handle(Command::SaveProvider { provider })
        .await
        .unwrap();
    let server = McpServerInput {
        id: None,
        name: "remote".into(),
        enabled: false,
        transport: McpTransport::Http {
            url: "http://127.0.0.1:9/mcp".into(),
        },
        secrets: vec![McpSecret {
            name: "Authorization".into(),
            value: Some("Bearer portable-mcp-1111".into()),
        }],
    };
    app.handle(Command::SaveMcpServer { server }).await.unwrap();
    app.handle(Command::SetBasePrompt {
        text: Some("Be brief.".into()),
    })
    .await
    .unwrap();
    let ResponseData::Session { session } = app
        .handle(Command::CreateSession {
            group_id: None,
            project_path: project.path().display().to_string(),
            agent_id: None,
            parent_id: None,
            target: Some(RunTarget::Henia {
                provider_id: "p".into(),
                model: "m".into(),
            }),
        })
        .await
        .unwrap()
    else {
        panic!()
    };
    let id = session.info.id;
    app.handle(Command::SendMessage {
        session_id: id.clone(),
        text: "Hi".into(),
        delivery: None,
    })
    .await
    .unwrap();
    loop {
        let (sid, event) = tokio::time::timeout(Duration::from_secs(30), events.recv())
            .await
            .unwrap()
            .unwrap();
        if sid == id && matches!(event, Event::TurnFinished { .. }) {
            break;
        }
    }

    assert!(files(home.path()).is_empty(), "{:?}", files(home.path()));
    assert!(
        files(project.path()).is_empty(),
        "the project is not touched by a plain chat"
    );
    let secrets = std::fs::read_to_string(data.path().join("secrets.json")).unwrap();
    assert!(secrets.contains("sk-portable-key-0000") && secrets.contains("portable-mcp-1111"));
}

#[tokio::test]
async fn tray_summary_shows_spending_and_sessions_waiting_for_the_user() {
    let data = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let app = App::open(&DataDir {
        path: data.path().to_path_buf(),
        portable: true,
    })
    .unwrap();
    let mut events = app.subscribe();
    let edit = r#"{"path":"a.txt","content":"x"}"#;
    let mock = MockServer::start(vec![
        Reply::text("Hello."),
        Reply::tool_calls(&[("w1", "write_file", edit)]),
        Reply::text("Done."),
    ])
    .await;
    let provider = ProviderInput {
        id: Some("p".into()),
        name: "p".into(),
        kind: ProviderKind::OpenaiCompatible,
        base_url: mock.url.clone(),
        api_key: None,
        role: Default::default(),
    };
    app.handle(Command::SaveProvider { provider })
        .await
        .unwrap();
    let ResponseData::Session { session } = app
        .handle(Command::CreateSession {
            group_id: None,
            project_path: project.path().display().to_string(),
            agent_id: None,
            parent_id: None,
            target: Some(RunTarget::Henia {
                provider_id: "p".into(),
                model: "m".into(),
            }),
        })
        .await
        .unwrap()
    else {
        panic!()
    };
    let id = session.info.id;
    let summary = |app: Arc<App>| async move {
        match app.handle(Command::GetUsageSummary).await.unwrap() {
            ResponseData::UsageSummary { summary } => summary,
            _ => unreachable!(),
        }
    };
    let send = |text: &str| Command::SendMessage {
        session_id: id.clone(),
        text: text.into(),
        delivery: None,
    };
    app.handle(send("Hi")).await.unwrap();
    let mut updates = 0;
    loop {
        let (sid, event) = tokio::time::timeout(Duration::from_secs(30), events.recv())
            .await
            .unwrap()
            .unwrap();
        if matches!(event, Event::UsageSummaryUpdated { .. }) {
            updates += 1;
        }
        if sid == id && matches!(event, Event::TurnFinished { .. }) {
            break;
        }
    }
    assert!(updates > 0, "the tray hears about changes");
    let after = summary(app.clone()).await;
    assert_eq!(after.today.requests, 1);
    assert_eq!(after.month.requests, 1);
    // The fake provider gives no price: counted as unknown, not as free.
    assert_eq!(after.today.unknown_cost_requests, 1);
    assert_eq!(after.running_sessions + after.waiting_for_user, 0);

    app.handle(send("Write it")).await.unwrap();
    let request = loop {
        let (_, event) = tokio::time::timeout(Duration::from_secs(30), events.recv())
            .await
            .unwrap()
            .unwrap();
        if let Event::PermissionRequested { request } = event {
            break request;
        }
    };
    assert_eq!(summary(app.clone()).await.waiting_for_user, 1);
    app.handle(Command::ResolvePermission {
        session_id: id.clone(),
        request_id: request.request_id,
        decision: henia_protocol::PermissionDecision::Deny,
    })
    .await
    .unwrap();
    loop {
        let (sid, event) = tokio::time::timeout(Duration::from_secs(30), events.recv())
            .await
            .unwrap()
            .unwrap();
        if sid == id && matches!(event, Event::TurnFinished { .. }) {
            break;
        }
    }
    let done = summary(app.clone()).await;
    assert_eq!((done.waiting_for_user, done.today.requests), (0, 3));
}
