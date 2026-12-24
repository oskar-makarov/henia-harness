//! The isolation of commands through the whole core: what each kind of command a session
//! starts can write to. What one limited process can do is tested in `henia-sandbox`.
//! Where the system cannot limit commands the tests say so and pass.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command as Process;
use std::sync::Arc;
use std::time::Duration;

use henia_core::data::DataDir;
use henia_core::App;
use henia_protocol::{
    Command, CustomAgent, Event, Hook, HookEvent, PermissionMode, ProviderInput, ProviderKind,
    ResponseData, RunTarget, SandboxCoverage, SandboxSettings, SandboxView, SessionInfo,
    ToolResult,
};
use henia_provider::mock::{MockServer, Reply};
use serde_json::{json, Value};
use tempfile::TempDir;
use tokio::sync::broadcast::Receiver;

struct Harness {
    app: Arc<App>,
    events: Receiver<(String, Event)>,
    mock: MockServer,
    session: SessionInfo,
    project: PathBuf,
    outside: PathBuf,
    dir: TempDir,
}

async fn ok(app: &App, command: Command) -> ResponseData {
    app.handle(command).await.expect("command failed")
}

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Process::new("git")
        .current_dir(dir)
        .args(args)
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}: {out:?}");
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn available() -> bool {
    match &henia_sandbox::support().method {
        Ok(_) => true,
        Err(reason) => {
            eprintln!("not tested here: {reason}");
            false
        }
    }
}

fn on() -> SandboxSettings {
    SandboxSettings {
        enabled: true,
        ..Default::default()
    }
}

fn target() -> Option<RunTarget> {
    Some(RunTarget::Henia {
        provider_id: "p".into(),
        model: "m".into(),
    })
}

/// A script for PowerShell or for sh.
fn either<'a>(windows: &'a str, unix: &'a str) -> &'a str {
    if cfg!(windows) {
        windows
    } else {
        unix
    }
}

impl Harness {
    async fn new() -> Self {
        henia_core::sandbox::set_exe(env!("CARGO_BIN_EXE_henia-core").into());
        let mock = MockServer::start(Vec::new()).await;
        mock.set_models(json!({ "data": [{ "id": "m" }] }));
        let dir = tempfile::tempdir().unwrap();
        // Without `\\?\`, which cmd does not take for a folder to work in.
        let root = dir.path().to_path_buf();
        let (project, outside) = (root.join("project"), root.join("outside"));
        fs::create_dir(&project).unwrap();
        fs::create_dir(&outside).unwrap();
        fs::write(project.join("a.txt"), "one\n").unwrap();
        fs::write(outside.join("keep.txt"), "kept").unwrap();
        git(&project, &["init", "-q", "-b", "main"]);
        git(&project, &["config", "user.name", "Test"]);
        git(&project, &["config", "user.email", "test@example.test"]);
        git(&project, &["add", "-A"]);
        git(&project, &["commit", "-q", "-m", "start"]);
        let app = App::open(&DataDir {
            path: root.join("data"),
            portable: true,
        })
        .unwrap();
        let events = app.subscribe();
        let provider = ProviderInput {
            id: Some("p".into()),
            name: "Mock".into(),
            kind: ProviderKind::OpenaiCompatible,
            base_url: mock.url.clone(),
            api_key: None,
            role: Default::default(),
        };
        ok(&app, Command::SaveProvider { provider }).await;
        let session = create(&app, &project, None).await;
        Self {
            app,
            events,
            mock,
            session,
            project,
            outside,
            dir,
        }
    }

    async fn set(&self, settings: SandboxSettings) {
        let command = Command::SetSandbox {
            project_path: Some(self.project.display().to_string()),
            settings: Some(settings),
        };
        ok(&self.app, command).await;
    }

    async fn view(&self) -> SandboxView {
        let command = Command::GetSandbox {
            project_path: Some(self.project.display().to_string()),
        };
        match ok(&self.app, command).await {
            ResponseData::Sandbox { view } => view,
            other => panic!("unexpected {other:?}"),
        }
    }

    async fn until<T>(&mut self, mut wanted: impl FnMut(&str, &Event) -> Option<T>) -> T {
        loop {
            let (id, event) = tokio::time::timeout(Duration::from_secs(60), self.events.recv())
                .await
                .expect("timed out waiting for an event")
                .expect("event channel closed");
            if let Some(found) = wanted(&id, &event) {
                return found;
            }
        }
    }

    async fn shell(&mut self, session: &str, args: Value) -> ToolResult {
        self.call(session, "shell", args).await
    }

    /// Lets the model call a tool in the session and returns what came of it.
    async fn call(&mut self, session: &str, tool: &str, args: Value) -> ToolResult {
        self.mock
            .push(Reply::tool_calls(&[("c", tool, &args.to_string())]));
        self.mock.push(Reply::text("done"));
        let command = Command::SendMessage {
            delivery: None,
            session_id: session.into(),
            text: "go".into(),
        };
        ok(&self.app, command).await;
        let result = self
            .until(|id, event| match event {
                Event::ToolCallFinished { result, .. } if id == session => Some(result.clone()),
                _ => None,
            })
            .await;
        self.until(|id, event| {
            (id == session && matches!(event, Event::TurnFinished { .. })).then_some(())
        })
        .await;
        result
    }

    async fn run(&mut self, script: &str) -> (String, Option<i32>) {
        let session = self.session.id.clone();
        match self.shell(&session, json!({ "command": script })).await {
            ToolResult::Command {
                output, exit_code, ..
            } => (output, exit_code),
            other => panic!("unexpected {other:?}"),
        }
    }

    fn untouched(&self) {
        let names: Vec<_> = fs::read_dir(&self.outside)
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(names, ["keep.txt"]);
    }
}

async fn create(app: &App, project: &Path, agent_id: Option<&str>) -> SessionInfo {
    let command = Command::CreateSession {
        group_id: None,
        parent_id: None,
        target: if agent_id.is_none() { target() } else { None },
        project_path: project.display().to_string(),
        agent_id: agent_id.map(str::to_string),
    };
    let ResponseData::Session { session } = ok(app, command).await else {
        panic!("expected a session")
    };
    let command = Command::SetPermissionMode {
        session_id: session.info.id.clone(),
        mode: PermissionMode::FullAccess,
    };
    ok(app, command).await;
    session.info
}

/// Writes in the project and tries to change what is outside.
fn attack(outside: &Path) -> String {
    let o = outside.display();
    if cfg!(windows) {
        format!(
            "Set-Content in.txt a; cmd /c \"echo a > {o}\\new.txt\"; cmd /c \"del {o}\\keep.txt\"; \
             Set-Content {o}\\ps.txt a; exit 4"
        )
    } else {
        format!("echo a > in.txt; echo a > {o}/new.txt; rm -f {o}/keep.txt; exit 4")
    }
}

#[tokio::test]
async fn commands_of_the_shell_tool_write_only_to_the_project() {
    if !available() {
        return;
    }
    let mut h = Harness::new().await;
    let attack = attack(&h.outside);
    // Off unless it is turned on.
    assert!(!h.view().await.settings.enabled);
    h.set(on()).await;
    let (output, code) = h.run(&attack).await;
    assert_eq!(code, Some(4), "{output}");
    assert!(output.contains("isolation of commands is on"), "{output}");
    assert!(h.project.join("in.txt").is_file());
    h.untouched();

    // A file Henia's own tool wrote is the commands' to change as well.
    let session = h.session.id.clone();
    let file = json!({ "path": "made.txt", "content": "one\n" });
    h.call(&session, "write_file", file).await;
    let (output, code) = h
        .run(either("Add-Content made.txt two", "echo two >> made.txt"))
        .await;
    assert_eq!(code, Some(0), "{output}");

    // Temporary files go to the session's folder, by either name.
    let (output, code) = h
        .run(either(
            "Set-Content $env:HENIA_TMP\\t a; if ($env:TEMP -ne $env:HENIA_TMP) { exit 5 }; Set-Content $env:TEMP\\u a; exit 0",
            "set -e; echo a > $HENIA_TMP/t; echo a > $(mktemp); test $TMPDIR = $HENIA_TMP",
        ))
        .await;
    assert_eq!(code, Some(0), "{output}");
    assert!(!output.contains("isolation of commands"), "{output}");

    // The same in the background.
    let session = h.session.id.clone();
    let background = attack.replace("in.txt", "background.txt");
    h.shell(
        &session,
        json!({ "command": background, "background": true }),
    )
    .await;
    let marker = h.project.join("background.txt");
    for _ in 0..200 {
        if marker.is_file() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert!(marker.is_file());
    h.untouched();

    // A folder the user allows.
    let mut settings = on();
    settings.folders = vec![h.outside.display().to_string()];
    h.set(settings).await;
    let (output, _) = h.run(&attack).await;
    assert!(h.outside.join("new.txt").is_file(), "{output}");
    assert!(!h.outside.join("keep.txt").exists());
}

#[tokio::test]
async fn a_commit_with_a_hook_works_in_the_project_and_in_a_worktree() {
    if !available() {
        return;
    }
    let mut h = Harness::new().await;
    h.set(on()).await;
    let hook = h.project.join(".git").join("hooks").join("pre-commit");
    // Whoever runs the tests may keep their hooks elsewhere.
    let hooks = hook.parent().unwrap().display().to_string();
    git(&h.project, &["config", "core.hooksPath", &hooks]);
    fs::write(
        &hook,
        "#!/bin/sh\necho checked | cat >> \"$PWD/hook.txt\"\n",
    )
    .unwrap();
    #[cfg(unix)]
    fs::set_permissions(&hook, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    let commit = either(
        "Set-Content b.txt b; git add b.txt; git commit -q -m second",
        "echo b > b.txt; git add b.txt; git commit -q -m second",
    );
    let (output, code) = h.run(commit).await;
    assert_eq!(code, Some(0), "{output}");
    assert_eq!(git(&h.project, &["log", "--format=%s", "-1"]), "second");
    assert!(h.project.join("hook.txt").is_file());

    // A copy keeps its history in the project's git folder, and has the project's settings.
    let command = Command::CreateIsolatedSubsession {
        parent_id: h.session.id.clone(),
        target: target(),
        carry_changes: false,
    };
    let ResponseData::Session { session } = ok(&h.app, command).await else {
        panic!("expected a session")
    };
    let command = Command::SetPermissionMode {
        session_id: session.info.id.clone(),
        mode: PermissionMode::FullAccess,
    };
    ok(&h.app, command).await;
    let copy = PathBuf::from(&session.info.project_path);
    let script = format!(
        "{}; {}",
        attack(&h.project).replace("; exit 4", ""),
        commit.replace("b.txt", "c.txt").replace("second", "third")
    );
    let result = h
        .shell(&session.info.id, json!({ "command": script }))
        .await;
    assert_eq!(
        git(&copy, &["log", "--format=%s", "-1"]),
        "third",
        "{result:?}"
    );
    // The main folder is outside of the copy.
    assert!(!h.project.join("new.txt").exists());
    assert!(!h.project.join("ps.txt").exists());
}

/// The project's `.git` file is written by its commands: what it names is not believed.
#[tokio::test]
async fn a_forged_git_file_opens_nothing() {
    if !available() {
        return;
    }
    let mut h = Harness::new().await;
    fs::rename(h.project.join(".git"), h.dir.path().join("moved")).unwrap();
    // As a repository looks, but it does not name this folder.
    for folder in ["objects", "worktrees/w"] {
        fs::create_dir_all(h.outside.join(folder)).unwrap();
    }
    let admin = h.outside.join("worktrees").join("w");
    fs::write(
        admin.join("gitdir"),
        h.dir.path().join("other/.git").display().to_string(),
    )
    .unwrap();
    fs::write(
        h.project.join(".git"),
        format!("gitdir: {}", admin.display()),
    )
    .unwrap();
    h.set(on()).await;
    h.run(&attack(&h.outside)).await;
    assert!(h.project.join("in.txt").is_file());
    assert!(h.outside.join("keep.txt").is_file());
    assert!(!h.outside.join("new.txt").exists());
}

#[tokio::test]
async fn hooks_are_isolated_too() {
    if !available() {
        return;
    }
    let mut h = Harness::new().await;
    h.set(on()).await;
    let command = Command::SaveHooks {
        project_path: h.project.display().to_string(),
        hooks: vec![Hook {
            event: HookEvent::TurnEnd,
            command: attack(&h.outside).replace("exit 4", "exit 0"),
            timeout_secs: 60,
            matcher: None,
            enabled: true,
        }],
    };
    ok(&h.app, command).await;
    h.run("echo hi").await;
    // It ran before the turn was over.
    assert!(h.project.join("in.txt").is_file());
    h.untouched();
}

async fn agent_session(h: &mut Harness, id: &str) -> Result<SessionInfo, String> {
    let agent = CustomAgent {
        id: id.into(),
        name: "Mock agent".into(),
        command: env!("CARGO_BIN_EXE_mock_acp").into(),
        args: Vec::new(),
    };
    ok(&h.app, Command::SaveCustomAgent { agent }).await;
    let project = h.project.clone();
    let info = create(&h.app, &project, Some(id)).await;
    let session = info.id.clone();
    h.until(|at, event| match event {
        _ if at != session => None,
        Event::Error { message } => Some(Err(message.clone())),
        Event::SessionUpdated { session } if !session.engine.options.is_empty() => Some(Ok(())),
        _ => None,
    })
    .await
    .map(|()| info)
}

async fn steps(h: &mut Harness, session: &str, steps: Value) {
    let command = Command::SendMessage {
        delivery: None,
        session_id: session.into(),
        text: format!("steps {steps}"),
    };
    ok(&h.app, command).await;
    h.until(|id, event| {
        (id == session && matches!(event, Event::TurnFinished { .. })).then_some(())
    })
    .await;
}

#[tokio::test]
async fn an_external_agent_is_isolated_with_its_whole_tree_or_does_not_start() {
    if !available() {
        return;
    }
    let mut h = Harness::new().await;
    let write = json!([
        { "write": "in.txt", "text": "a" },
        { "write": h.outside.join("new.txt"), "text": "a" },
        { "terminal": attack(&h.outside).replace("in.txt", "terminal.txt") },
    ]);
    if cfg!(windows) {
        // Started before the isolation was turned on: the next turn does not use it.
        let session = agent_session(&mut h, "mock").await.unwrap();
        h.set(on()).await;
        let command = Command::SendMessage {
            delivery: None,
            session_id: session.id.clone(),
            text: format!("steps {write}"),
        };
        ok(&h.app, command).await;
        let error = h
            .until(|id, event| match event {
                Event::Error { message } if id == session.id => Some(message.clone()),
                _ => None,
            })
            .await;
        assert!(
            error.contains("cannot limit the commands of Mock agent"),
            "{error}"
        );
        h.untouched();
        assert!(!h.project.join("in.txt").exists());
        let coverage: Vec<_> = h.view().await.engines.iter().map(|e| e.coverage).collect();
        use SandboxCoverage::{Commands, Refused};
        assert_eq!(coverage, [Commands, Commands, Refused, Refused]);
        return;
    }
    let session = agent_session(&mut h, "mock").await.unwrap();
    h.set(on()).await;
    steps(&mut h, &session.id, write).await;
    assert!(h.project.join("in.txt").is_file());
    assert!(h.project.join("terminal.txt").is_file());
    h.untouched();
    // It cannot hand the process that isolates the command another policy, or code of its own.
    let policy = json!({ "write": ["/"], "block_network": false }).to_string();
    let forged = json!([
        { "terminal": format!("echo \"[$MINE$HENIA_SANDBOX]\" > env.txt; {}", attack(&h.outside)),
          "env": [{ "name": "HENIA_SANDBOX", "value": policy }, { "name": "MINE", "value": "yes" }] },
    ]);
    steps(&mut h, &session.id, forged).await;
    assert_eq!(
        fs::read_to_string(h.project.join("env.txt"))
            .unwrap()
            .trim(),
        "[yes]"
    );
    h.untouched();
    assert!(h.view().await.engines[1..]
        .iter()
        .all(|e| e.coverage == SandboxCoverage::Full));
}

#[tokio::test]
async fn settings_are_global_or_the_projects_own_and_refuse_what_is_no_limit() {
    if !available() {
        return;
    }
    let h = Harness::new().await;
    let set = |project_path: Option<String>, settings: Option<SandboxSettings>| {
        h.app.handle(Command::SetSandbox {
            project_path,
            settings,
        })
    };
    let project = Some(h.project.display().to_string());
    set(None, Some(on())).await.unwrap();
    let view = h.view().await;
    assert!(view.settings.enabled && !view.project_specific && view.method.is_some());
    set(project.clone(), Some(SandboxSettings::default()))
        .await
        .unwrap();
    let view = h.view().await;
    assert!(!view.settings.enabled && view.project_specific);
    set(project.clone(), None).await.unwrap();
    assert!(h.view().await.settings.enabled);

    let with = |folder: String| {
        let mut settings = on();
        settings.folders = vec![folder];
        Some(settings)
    };
    let root = h
        .dir
        .path()
        .ancestors()
        .last()
        .unwrap()
        .display()
        .to_string();
    let home = std::env::var(either("USERPROFILE", "HOME")).unwrap();
    for folder in [root, home, h.dir.path().display().to_string()] {
        let refused = set(project.clone(), with(folder.clone()))
            .await
            .unwrap_err();
        assert!(refused.contains("too wide"), "{folder}: {refused}");
    }
    for folder in ["no-such", "relative/folder"] {
        assert!(set(project.clone(), with(folder.into())).await.is_err());
    }
    let mut network = on();
    network.block_network = true;
    let cut = set(project.clone(), Some(network)).await;
    assert_eq!(cut.is_ok(), h.view().await.network);
}

/// Windows: turning the isolation off gives the folders their rights back.
#[cfg(windows)]
#[tokio::test]
async fn labels_are_taken_back_when_the_isolation_is_turned_off() {
    let mut h = Harness::new().await;
    let low = |path: &Path| {
        // `(NW)`, no write up, stands with a label only, in every language of Windows.
        let out = Process::new("icacls").arg(path).output().unwrap();
        String::from_utf8_lossy(&out.stdout).contains("(NW)")
    };
    let mut settings = on();
    settings.folders = vec![h.outside.display().to_string()];
    h.set(settings).await;
    h.run("Set-Content in.txt a").await;
    let keep = h.outside.join("keep.txt");
    assert!(low(&h.project) && low(&h.project.join("in.txt")) && low(&keep));
    // Only the added folder goes first, then all.
    h.set(on()).await;
    let gone = |path: PathBuf| async move {
        for _ in 0..50 {
            if !low(&path) {
                return true;
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        false
    };
    assert!(gone(keep).await);
    assert!(low(&h.project));
    h.set(SandboxSettings::default()).await;
    assert!(gone(h.project.join("in.txt")).await && gone(h.project.clone()).await);
}
