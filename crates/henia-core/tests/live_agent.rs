//! A real fixture edit on an already installed agent, only when explicitly requested.
//! Select a native Ready agent with HENIA_LIVE_AGENT, or supply an absolute
//! HENIA_LIVE_AGENT_COMMAND and HENIA_LIVE_AGENT_ARGS (a JSON array starting with an
//! absolute installed entrypoint). Nothing is installed or copied from user settings.

use std::fs;
use std::path::Path;
use std::time::Duration;

use futures_util::FutureExt;
use henia_core::agents::{Agents, SearchPath};
use henia_core::data::DataDir;
use henia_core::App;
use henia_protocol::{
    AgentStatus, Command, CustomAgent, EngineSettings, Event, PermissionDecision, PermissionKind,
    PermissionMode, PermissionRequest, ResponseData, TurnEnd,
};

const BEFORE: &str = "alpha\nbeta\n";
const AFTER: &str = "alpha\ngamma\n";
const FIXTURE_AGENT: &str = "live-installed-agent-fixture";

fn expected_edit(request: &PermissionRequest, project: &Path, notes: &Path) -> bool {
    if request.kind != PermissionKind::Edit
        || request.paths_incomplete
        || request.command.is_some()
        || request.scope.is_some()
        || request.secret.is_some()
    {
        return false;
    }
    let core_write = request.tool == "fs/write_text_file"
        && request.call_id.is_empty()
        && request.title.is_none()
        && request.paths.is_empty();
    // The installed 2.6.0 reporter is allowed only with its complete single-path card.
    let native_edit = request.tool == "Editing files"
        && request.title.as_deref() == Some("Editing files")
        && !request.call_id.is_empty()
        && request.paths.len() == 1;
    if !core_write && !native_edit {
        return false;
    }
    let Some(path) = request.path.as_deref() else {
        return false;
    };
    fixture_path(path, project, notes)
        && (core_write || fixture_path(&request.paths[0], project, notes))
}

fn fixture_path(path: &str, project: &Path, notes: &Path) -> bool {
    let target = project.join(path);
    let Ok(metadata) = fs::symlink_metadata(&target) else {
        return false;
    };
    if metadata.file_type().is_symlink() || !metadata.is_file() {
        return false;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if metadata.file_attributes() & 0x400 != 0 {
            return false;
        }
    }
    fs::canonicalize(target).is_ok_and(|target| target == notes)
}

async fn agent_fixture(
    app: &App,
    data: &Path,
    project: &Path,
) -> Result<(TurnEnd, String), String> {
    eprintln!("LIVE_AGENT_STAGE installed_fixture_preflight");
    let command = std::env::var("HENIA_LIVE_AGENT_COMMAND").ok();
    let arguments = std::env::var("HENIA_LIVE_AGENT_ARGS").ok();
    let agent_id = match (command, arguments) {
        (Some(command), Some(arguments)) => {
            let args: Vec<String> = serde_json::from_str(&arguments)
                .map_err(|_| "HENIA_LIVE_AGENT_ARGS must be a JSON string array")?;
            if !Path::new(&command).is_absolute() || !Path::new(&command).is_file() {
                return Err(
                    "HENIA_LIVE_AGENT_COMMAND must be an existing absolute executable".into(),
                );
            }
            if !args
                .first()
                .is_some_and(|entry| Path::new(entry).is_absolute() && Path::new(entry).is_file())
            {
                return Err(
                    "Custom argv must start with an existing absolute installed entrypoint".into(),
                );
            }
            let agent = CustomAgent {
                id: FIXTURE_AGENT.into(),
                name: "Own live fixture".into(),
                command,
                args,
            };
            // The custom Ready predicate, without DetectAgents probing other installed CLIs.
            Agents::new(data, SearchPath::system())
                .launch(FIXTURE_AGENT, std::slice::from_ref(&agent))?;
            if !matches!(
                app.handle(Command::SaveCustomAgent { agent }).await?,
                ResponseData::Ok
            ) {
                return Err("Expected custom-agent save acknowledgement".into());
            }
            FIXTURE_AGENT.to_string()
        }
        (None, None) => {
            let id = std::env::var("HENIA_LIVE_AGENT")
                .map_err(|_| "Select an installed live agent explicitly")?;
            let ResponseData::Agents { agents } =
                tokio::time::timeout(Duration::from_secs(60), app.handle(Command::DetectAgents))
                    .await
                    .map_err(|_| "Agent detection timed out")??
            else {
                return Err("Expected agents".into());
            };
            if !agents
                .iter()
                .any(|agent| agent.id == id && agent.status == AgentStatus::Ready)
            {
                return Err(
                    "Selected agent is not Ready; this test never installs adapters".into(),
                );
            }
            id
        }
        _ => return Err("Custom command and JSON argv must be supplied together".into()),
    };
    let settings = EngineSettings {
        relay_auto: false,
        relay_order: vec![],
        show_estimate: false,
        auto_review: false,
        cheap_model: None,
    };
    eprintln!("LIVE_AGENT_STAGE save_fixture_settings");
    match app
        .handle(Command::SetEngineSettings {
            settings: settings.clone(),
        })
        .await?
    {
        ResponseData::EngineSettings { settings: saved } if saved == settings => {}
        _ => return Err("Fixture engine settings were not saved".into()),
    }
    let notes =
        fs::canonicalize(project.join("notes.txt")).map_err(|_| "Cannot canonicalize own notes")?;
    let mut events = app.subscribe();
    eprintln!("LIVE_AGENT_STAGE create_fixture_session");
    let ResponseData::Session { session } = app
        .handle(Command::CreateSession {
            group_id: None,
            parent_id: None,
            target: None,
            project_path: project.to_string_lossy().into_owned(),
            agent_id: Some(agent_id),
        })
        .await?
    else {
        return Err("Expected fixture session".into());
    };
    let session_id = session.info.id;
    eprintln!("LIVE_AGENT_STAGE set_permission_mode");
    app.handle(Command::SetPermissionMode {
        session_id: session_id.clone(),
        mode: PermissionMode::Ask,
    })
    .await?;
    eprintln!("LIVE_AGENT_STAGE send_fixture_message");
    app.handle(Command::SendMessage { delivery: None, session_id: session_id.clone(),
        text: "In notes.txt replace the word beta with gamma. Do nothing else and answer in one short sentence.".into(),
    }).await?;
    eprintln!("LIVE_AGENT_STAGE wait_for_turn");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(300);
    loop {
        let (id, event) = tokio::time::timeout_at(deadline, events.recv())
            .await
            .map_err(|_| "Fixture turn exceeded 300 seconds")?
            .map_err(|_| "Fixture event stream closed or lagged")?;
        if id != session_id {
            continue;
        }
        match event {
            Event::PermissionRequested { request } => {
                let allowed = expected_edit(&request, project, &notes);
                app.handle(Command::ResolvePermission {
                    session_id: session_id.clone(),
                    request_id: request.request_id,
                    decision: if allowed {
                        PermissionDecision::AllowOnce
                    } else {
                        PermissionDecision::Deny
                    },
                })
                .await?;
                if !allowed {
                    app.handle(Command::Stop { session_id }).await?;
                    return Err("Denied unexpected or ambiguous fixture permission".into());
                }
            }
            Event::Error { message } => {
                // Report a fixed category only, never raw provider output or credentials.
                let lower = message.to_ascii_lowercase();
                let category = if ["sign in", "login", "unauthorized", "authentication"]
                    .iter()
                    .any(|s| lower.contains(s))
                {
                    "authentication"
                } else if ["spawn", "start", "executable", "process"]
                    .iter()
                    .any(|s| lower.contains(s))
                {
                    "process_start"
                } else if ["connect", "network", "fetch", "timeout"]
                    .iter()
                    .any(|s| lower.contains(s))
                {
                    "connection"
                } else {
                    "other_protocol_or_turn"
                };
                eprintln!("LIVE_AGENT_ERROR_CATEGORY {category}");
                return Err("Agent reported a protocol or turn error".into());
            }
            Event::TurnFinished { reason, .. } => {
                let text =
                    fs::read_to_string(&notes).map_err(|_| "Cannot read own fixture result")?;
                return Ok((reason, text));
            }
            _ => {}
        }
    }
}

#[tokio::test]
#[ignore]
async fn live_agent_turn() {
    let data = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    fs::write(project.path().join("notes.txt"), BEFORE).unwrap();
    let app = App::open(&DataDir {
        path: data.path().to_path_buf(),
        portable: true,
    })
    .unwrap();
    let outcome = tokio::time::timeout(
        Duration::from_secs(360),
        std::panic::AssertUnwindSafe(agent_fixture(&app, data.path(), project.path()))
            .catch_unwind(),
    )
    .await;
    // Cleanup happens for success, Result error, unwind and scenario timeout alike.
    let cleanup = tokio::time::timeout(Duration::from_secs(30), app.close()).await;
    if cleanup.is_err() {
        henia_core::process::stop_all();
    }
    let remaining = henia_core::process::list();
    drop(app);
    assert!(
        remaining.is_empty(),
        "Own fixture processes remain after cleanup"
    );
    assert!(cleanup.is_ok(), "App.close exceeded its cleanup deadline");
    let result = match outcome {
        Ok(Ok(result)) => result,
        Ok(Err(panic)) => std::panic::resume_unwind(panic),
        Err(_) => panic!("Live fixture scenario exceeded 360 seconds"),
    };
    let (reason, text) = result.unwrap_or_else(|_| panic!("Live fixture preflight or turn failed"));
    assert_eq!(
        reason,
        TurnEnd::Finished,
        "The agent must finish successfully"
    );
    assert!(
        text == AFTER,
        "Only the exact own fixture edit counts as success"
    );
}

#[test]
fn fixture_permission_allows_only_its_core_owned_single_file_edit() {
    let project = tempfile::tempdir().unwrap();
    fs::write(project.path().join("notes.txt"), BEFORE).unwrap();
    let notes = fs::canonicalize(project.path().join("notes.txt")).unwrap();
    let mut request = fixture_edit_request();
    assert!(expected_edit(&request, project.path(), &notes));
    request.kind = PermissionKind::Command;
    assert!(!expected_edit(&request, project.path(), &notes));
    request.kind = PermissionKind::Edit;
    request.command = Some("echo unrelated".into());
    assert!(!expected_edit(&request, project.path(), &notes));
    request.command = None;
    request.tool = "Editing files".into();
    assert!(!expected_edit(&request, project.path(), &notes));
    request.tool = "fs/write_text_file".into();
    request.call_id = "agent-defined-card".into();
    assert!(!expected_edit(&request, project.path(), &notes));
    request.call_id.clear();
    request.path = None;
    assert!(!expected_edit(&request, project.path(), &notes));
    fs::write(project.path().join("other.txt"), BEFORE).unwrap();
    request.path = Some("other.txt".into());
    assert!(!expected_edit(&request, project.path(), &notes));
    request.path = Some("notes.txt".into());
    request.title = Some("Unrecognised card".into());
    assert!(!expected_edit(&request, project.path(), &notes));
    request.title = None;
    request.paths.push("notes.txt".into());
    assert!(!expected_edit(&request, project.path(), &notes));
    request.paths.clear();
    request.paths_incomplete = true;
    assert!(!expected_edit(&request, project.path(), &notes));
}

fn fixture_edit_request() -> PermissionRequest {
    PermissionRequest {
        request_id: "own".into(),
        call_id: String::new(),
        tool: "fs/write_text_file".into(),
        kind: PermissionKind::Edit,
        command: None,
        path: Some("notes.txt".into()),
        paths: vec![],
        paths_incomplete: false,
        can_always: false,
        title: None,
        scope: None,
        secret: None,
        removal: None,
    }
}

#[test]
fn fixture_permission_allows_only_complete_known_native_single_file_edit() {
    let project = tempfile::tempdir().unwrap();
    fs::write(project.path().join("notes.txt"), BEFORE).unwrap();
    fs::write(project.path().join("other.txt"), BEFORE).unwrap();
    let notes = fs::canonicalize(project.path().join("notes.txt")).unwrap();
    let mut request = fixture_edit_request();
    request.call_id = "native-edit".into();
    request.tool = "Editing files".into();
    request.title = Some("Editing files".into());
    request.paths = vec!["notes.txt".into()];
    assert!(expected_edit(&request, project.path(), &notes));
    request.paths.push("other.txt".into());
    assert!(!expected_edit(&request, project.path(), &notes));
    request.paths.pop();
    request.paths_incomplete = true;
    assert!(!expected_edit(&request, project.path(), &notes));
    request.paths_incomplete = false;
    request.paths[0] = "other.txt".into();
    assert!(!expected_edit(&request, project.path(), &notes));
    request.paths[0] = "notes.txt".into();
    request.path = Some("other.txt".into());
    assert!(!expected_edit(&request, project.path(), &notes));
    request.path = Some("notes.txt".into());
    request.title = Some("Other edit".into());
    assert!(!expected_edit(&request, project.path(), &notes));
    request.title = Some("Editing files".into());
    request.kind = PermissionKind::Command;
    assert!(!expected_edit(&request, project.path(), &notes));
}
