//! Bringing MCP servers, skills and instructions over from other agent programs, on a fake
//! home with the configuration of each. Secret values end up only in Henia's secret store.

use std::fs;
use std::path::Path;

use henia_core::data::DataDir;
use henia_core::App;
use henia_protocol::{
    Command, ImportChoice, ImportOutcome, InventoryKind, McpTransport, ProviderInput, ProviderKind,
    ResponseData, RunTarget,
};

const GITHUB_TOKEN: &str = "ghp_fake_token_1111";
const BEARER: &str = "Bearer fake_bearer_2222";
const WINDSURF_KEY: &str = "fake_windsurf_key_3333";
const SECRETS: [&str; 3] = [GITHUB_TOKEN, "fake_bearer_2222", WINDSURF_KEY];

fn write(path: &Path, text: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

/// A home with the settings of Claude Code, Claude Desktop, Codex, Cursor, Windsurf and
/// Gemini CLI, as their documentation describes them. Commands do not exist and addresses
/// are closed ports, so nothing real runs.
fn fake_home(home: &Path) {
    write(
        &home.join(".claude.json"),
        &format!(
            r#"{{"mcpServers":{{
                "github":{{"type":"stdio","command":"henia-test-no-such-server","args":["--stdio"],"env":{{"GITHUB_TOKEN":"{GITHUB_TOKEN}"}}}},
                "remote":{{"type":"http","url":"http://127.0.0.1:9/mcp","headers":{{"Authorization":"{BEARER}"}}}}}}}}"#
        ),
    );
    write(
        &home.join("AppData/Claude/claude_desktop_config.json"),
        r#"{"mcpServers":{"desktop-files":{"command":"henia-test-no-such-files","args":["C:/docs"]}}}"#,
    );
    write(
        &home.join(".codex/config.toml"),
        "[mcp_servers.codex-docs]\ncommand = \"henia-test-no-such-docs\"\nargs = [\"serve\"]\n",
    );
    write(
        &home.join(".cursor/mcp.json"),
        r#"{"mcpServers":{"cursor-linear":{"url":"http://127.0.0.1:9/linear"}}}"#,
    );
    write(
        &home.join(".codeium/windsurf/mcp_config.json"),
        &format!(
            r#"{{"mcpServers":{{"windsurf-search":{{"serverUrl":"http://127.0.0.1:9/search","headers":{{"X-Key":"{WINDSURF_KEY}"}}}}}}}}"#
        ),
    );
    write(
        &home.join(".gemini/settings.json"),
        r#"{"mcpServers":{"gemini-events":{"url":"http://127.0.0.1:9/sse"}}}"#,
    );
    write(
        &home.join(".claude/skills/pdf/SKILL.md"),
        "---\nname: pdf\ndescription: Work with PDFs\n---\nUse pdftotext.",
    );
    write(&home.join(".claude/skills/pdf/helper.py"), "print(1)");
    write(&home.join(".claude/CLAUDE.md"), "Answer briefly.");
    // Sign-ins of other programs: never read.
    write(
        &home.join(".claude/.credentials.json"),
        r#"{"token":"fake_oauth_9999"}"#,
    );
}

#[tokio::test]
async fn servers_skills_and_instructions_come_over_with_secrets_only_in_the_store() {
    let home = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    fake_home(home.path());
    std::env::set_var("HENIA_IMPORT_HOME", home.path());
    std::env::set_var("HENIA_NO_BROWSER", "1");

    let app = App::open(&DataDir {
        path: data.path().to_path_buf(),
        portable: true,
    })
    .unwrap();
    let mut events = app.subscribe();
    let repo = tempfile::tempdir().unwrap();
    write(
        &repo.path().join(".mcp.json"),
        r#"{"mcpServers":{"repo-tool":{"command":"henia-test-no-such-repo-tool"}}}"#,
    );
    let ResponseData::Inventory { items, notes } = app
        .handle(Command::ImportInventory {
            project_path: Some(repo.path().display().to_string()),
        })
        .await
        .unwrap()
    else {
        panic!()
    };
    assert!(
        notes.iter().any(|n| n.contains("Cloud connectors")),
        "{notes:?}"
    );
    let listed = serde_json::to_string(&items).unwrap();
    assert!(!listed.contains("fake_oauth_9999"));
    let mut choices: Vec<ImportChoice> = items
        .iter()
        .flat_map(|item| {
            item.entries.iter().map(|entry| ImportChoice {
                source: item.source.clone(),
                kind: item.kind,
                path: item.path.clone(),
                name: entry.name.clone(),
            })
        })
        .collect();
    assert_eq!(choices.len(), 10, "{listed}");
    // A file nobody listed is refused, whatever the client says it is.
    choices.push(ImportChoice {
        source: "claude".into(),
        kind: InventoryKind::McpServers,
        path: home
            .path()
            .join(".claude/.credentials.json")
            .display()
            .to_string(),
        name: "token".into(),
    });

    let ResponseData::ImportReport { results } = app
        .handle(Command::ApplyImport {
            choices,
            with_secrets: true,
        })
        .await
        .unwrap()
    else {
        panic!()
    };
    let outcome = |name: &str| {
        results
            .iter()
            .find(|r| r.choice.name == name)
            .map(|r| (r.outcome, r.detail.clone().unwrap_or_default()))
            .unwrap()
    };
    for name in [
        "github",
        "remote",
        "desktop-files",
        "codex-docs",
        "cursor-linear",
        "windsurf-search",
        "gemini-events",
        "pdf",
        "CLAUDE.md",
    ] {
        assert_eq!(
            outcome(name).0,
            ImportOutcome::Imported,
            "{name}: {results:?}"
        );
    }
    assert_eq!(outcome("token").0, ImportOutcome::Failed);
    // A program from a project's file does not start until the user turns it on.
    assert_eq!(outcome("repo-tool").0, ImportOutcome::Imported);
    assert!(outcome("repo-tool").1.contains("Turned off"));

    // Each server came over as its program means it.
    let ResponseData::McpServers { servers } = app.handle(Command::ListMcpServers).await.unwrap()
    else {
        panic!()
    };
    let server = |name: &str| servers.iter().find(|s| s.name == name).unwrap();
    assert!(matches!(
        &server("github").transport,
        McpTransport::Stdio { command, args, .. } if command == "henia-test-no-such-server" && args == &["--stdio"]
    ));
    assert_eq!(server("github").secret_names, ["GITHUB_TOKEN"]);
    assert!(server("github").enabled && !server("repo-tool").enabled);
    assert_eq!(server("github").imported_from.as_deref(), Some("claude"));
    assert!(
        matches!(&server("remote").transport, McpTransport::Http { url } if url == "http://127.0.0.1:9/mcp")
    );
    assert_eq!(server("remote").secret_names, ["Authorization"]);
    assert!(
        matches!(&server("gemini-events").transport, McpTransport::Sse { url } if url == "http://127.0.0.1:9/sse")
    );
    assert!(matches!(
        &server("cursor-linear").transport,
        McpTransport::Http { .. }
    ));
    assert_eq!(server("windsurf-search").secret_names, ["X-Key"]);

    // The skill folder was copied, the instructions added to the visible base prompt.
    let skill = data.path().join("skills/pdf");
    assert!(skill.join("SKILL.md").is_file() && skill.join("helper.py").is_file());
    let ResponseData::Skills { skills } = app
        .handle(Command::ListSkills { project_path: None })
        .await
        .unwrap()
    else {
        panic!()
    };
    assert_eq!(skills[0].imported_from.as_deref(), Some("claude"));
    let provider = ProviderInput {
        id: Some("p".into()),
        name: "p".into(),
        kind: ProviderKind::OpenaiCompatible,
        base_url: "http://127.0.0.1:9".into(),
        api_key: None,
        role: Default::default(),
    };
    app.handle(Command::SaveProvider { provider })
        .await
        .unwrap();
    let project = tempfile::tempdir().unwrap();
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
    let ResponseData::SystemPrompt { prompt } = app
        .handle(Command::GetSystemPrompt {
            session_id: session.info.id,
        })
        .await
        .unwrap()
    else {
        panic!()
    };
    assert!(prompt.blocks[0]
        .text
        .contains("# Instructions imported from claude (CLAUDE.md)\n\nAnswer briefly."));

    // Values are in the secret store and nowhere else: not in the report, the events or the
    // database.
    let secrets = fs::read_to_string(data.path().join("secrets.json")).unwrap();
    for secret in SECRETS {
        assert!(secrets.contains(secret), "{secret} is not in the store");
    }
    let mut seen = Vec::new();
    while let Ok(event) = events.try_recv() {
        seen.push(event);
    }
    let shown = [
        serde_json::to_string(&results).unwrap(),
        serde_json::to_string(&servers).unwrap(),
        serde_json::to_string(&seen).unwrap(),
    ];
    for (secret, shown) in SECRETS
        .iter()
        .flat_map(|s| shown.iter().map(move |t| (s, t)))
    {
        assert!(!shown.contains(secret), "{secret} leaked into {shown}");
    }
    for entry in fs::read_dir(data.path()).unwrap().flatten() {
        if entry.file_name() == "secrets.json" || !entry.path().is_file() {
            continue;
        }
        let bytes = fs::read(entry.path()).unwrap();
        for secret in SECRETS {
            assert!(
                !bytes.windows(secret.len()).any(|w| w == secret.as_bytes()),
                "{secret} is in {:?}",
                entry.file_name()
            );
        }
    }

    // A second import skips what is already there.
    let again = app
        .handle(Command::ApplyImport {
            choices: vec![ImportChoice {
                source: "claude".into(),
                kind: InventoryKind::McpServers,
                path: home.path().join(".claude.json").display().to_string(),
                name: "github".into(),
            }],
            with_secrets: false,
        })
        .await
        .unwrap();
    let ResponseData::ImportReport { results } = again else {
        panic!()
    };
    assert_eq!(results[0].outcome, ImportOutcome::Skipped);
}
