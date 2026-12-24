//! Isolated copies for children of a session: making and deleting them, applying their
//! changes with and without conflicts, the path restriction inside a copy, leftovers, and
//! several attempts at one task. Needs git 2.40 or newer on the PATH.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command as Process;
use std::sync::Arc;
use std::time::Duration;

use henia_core::data::DataDir;
use henia_core::App;
use henia_protocol::{
    ApplyOutcome, AttemptGroup, AttemptState, Command, Event, PermissionDecision, PermissionMode,
    ProviderInput, ProviderKind, ResponseData, RunTarget, SessionInfo, TurnEnd, WorkspaceKind,
    WorkspaceStatus,
};
use henia_provider::mock::{MockServer, Reply};
use serde_json::{json, Value};
use tempfile::TempDir;
use tokio::sync::broadcast::Receiver;

struct Harness {
    app: Arc<App>,
    events: Receiver<(String, Event)>,
    mock: MockServer,
    parent: String,
    project: TempDir,
    data: TempDir,
}

async fn ok(app: &App, command: Command) -> ResponseData {
    app.handle(command).await.expect("command failed")
}

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Process::new("git")
        .current_dir(dir)
        .args(args)
        .output()
        .expect("git runs");
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn init_repo(dir: &Path) {
    git(dir, &["init", "-q", "-b", "main"]);
    git(dir, &["config", "user.name", "Test"]);
    git(dir, &["config", "user.email", "test@example.test"]);
    git(dir, &["config", "core.autocrlf", "false"]);
    git(dir, &["add", "-A"]);
    git(dir, &["commit", "-q", "-m", "start"]);
}

fn call(id: &str, name: &str, arguments: Value) -> Reply {
    Reply::tool_calls(&[(id, name, &arguments.to_string())])
}

impl Harness {
    /// A project with `a.txt` and `b.txt`; a git repository when `git_repo`.
    async fn new(git_repo: bool, mode: PermissionMode) -> Self {
        let mock = MockServer::start(Vec::new()).await;
        mock.set_models(
            json!({ "data": [{ "id": "parent" }, { "id": "child-a" }, { "id": "child-b" }] }),
        );
        let data = tempfile::tempdir().unwrap();
        let project = tempfile::tempdir().unwrap();
        fs::write(project.path().join("a.txt"), "one\ntwo\nthree\n").unwrap();
        fs::write(project.path().join("b.txt"), "bee\n").unwrap();
        if git_repo {
            init_repo(project.path());
        }
        let app = App::open(&DataDir {
            path: data.path().to_path_buf(),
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
        let create = Command::CreateSession {
            group_id: None,
            project_path: project.path().to_string_lossy().into_owned(),
            agent_id: None,
            parent_id: None,
            target: Some(target("parent")),
        };
        let ResponseData::Session { session } = ok(&app, create).await else {
            panic!("expected a session")
        };
        let parent = session.info.id;
        ok(
            &app,
            Command::SetPermissionMode {
                session_id: parent.clone(),
                mode,
            },
        )
        .await;
        Self {
            app,
            events,
            mock,
            parent,
            project,
            data,
        }
    }

    fn origin(&self) -> PathBuf {
        self.project.path().to_path_buf()
    }

    async fn isolated_child(&self, carry_changes: bool) -> SessionInfo {
        let command = Command::CreateIsolatedSubsession {
            parent_id: self.parent.clone(),
            target: Some(target("child-a")),
            carry_changes,
        };
        let ResponseData::Session { session } = ok(&self.app, command).await else {
            panic!("expected a session")
        };
        session.info
    }

    async fn workspaces(&self) -> Vec<WorkspaceStatus> {
        let command = Command::ListWorkspaces {
            session_id: Some(self.parent.clone()),
        };
        let ResponseData::Workspaces { workspaces } = ok(&self.app, command).await else {
            panic!("expected copies")
        };
        workspaces
    }

    async fn apply(&self, workspace_id: &str, with_conflicts: bool) -> ApplyOutcome {
        let command = Command::ApplyWorkspace {
            workspace_id: workspace_id.into(),
            with_conflicts,
        };
        let ResponseData::Applied { outcome } = ok(&self.app, command).await else {
            panic!("expected an outcome")
        };
        outcome
    }

    async fn until(&mut self, wanted: impl Fn(&str, &Event) -> bool) -> (String, Event) {
        loop {
            let (id, event) = tokio::time::timeout(Duration::from_secs(60), self.events.recv())
                .await
                .expect("timed out waiting for an event")
                .expect("event channel closed");
            if wanted(&id, &event) {
                return (id, event);
            }
        }
    }
}

fn target(model: &str) -> RunTarget {
    RunTarget::Henia {
        provider_id: "p".into(),
        model: model.into(),
    }
}

#[tokio::test]
async fn a_git_copy_is_a_worktree_on_its_own_branch_and_is_deleted_with_it() {
    let h = Harness::new(true, PermissionMode::Ask).await;
    let child = h.isolated_child(false).await;
    let copy_path = PathBuf::from(&child.project_path);
    assert!(child.workspace_id.is_some());
    assert!(copy_path.starts_with(h.data.path()), "{copy_path:?}");
    assert_eq!(
        fs::read_to_string(copy_path.join("a.txt")).unwrap(),
        "one\ntwo\nthree\n"
    );

    let list = h.workspaces().await;
    assert_eq!(list.len(), 1);
    let status = &list[0];
    assert_eq!(status.workspace.kind, WorkspaceKind::GitWorktree);
    assert_eq!(
        status.workspace.session_id.as_deref(),
        Some(child.id.as_str())
    );
    assert!(!status.unapplied && status.exists);
    let branch = status.workspace.branch.clone().unwrap();
    assert!(git(&h.origin(), &["branch", "--list", &branch]).contains(&branch));

    // A change in the copy is work that would be lost: deleting needs force.
    fs::write(copy_path.join("new.txt"), "fresh\n").unwrap();
    let id = status.workspace.id.clone();
    assert!(h.workspaces().await[0].unapplied);
    let refused = h
        .app
        .handle(Command::DeleteWorkspace {
            workspace_id: id.clone(),
            force: false,
        })
        .await;
    assert!(refused.unwrap_err().contains("not applied"));
    assert!(copy_path.exists());
    ok(
        &h.app,
        Command::DeleteWorkspace {
            workspace_id: id,
            force: true,
        },
    )
    .await;
    assert!(!copy_path.exists());
    assert!(h.workspaces().await.is_empty());
    assert_eq!(git(&h.origin(), &["branch", "--list", &branch]), "");
    assert!(!git(&h.origin(), &["worktree", "list"]).contains(&child.project_path));
}

#[tokio::test]
async fn changes_not_yet_committed_can_be_carried_into_the_copy() {
    let h = Harness::new(true, PermissionMode::Ask).await;
    fs::write(h.origin().join("b.txt"), "bee, edited\n").unwrap();
    fs::write(h.origin().join("untracked.txt"), "loose\n").unwrap();
    let plain = h.isolated_child(false).await;
    let carried = h.isolated_child(true).await;
    let read =
        |s: &SessionInfo, f: &str| fs::read_to_string(Path::new(&s.project_path).join(f)).ok();
    assert_eq!(read(&plain, "b.txt").as_deref(), Some("bee\n"));
    assert_eq!(read(&plain, "untracked.txt"), None);
    assert_eq!(read(&carried, "b.txt").as_deref(), Some("bee, edited\n"));
    assert_eq!(read(&carried, "untracked.txt").as_deref(), Some("loose\n"));
    // The carried changes are where the copy started: they are not its own changes.
    let list = h.workspaces().await;
    let carried_status = list
        .iter()
        .find(|s| s.workspace.session_id.as_deref() == Some(carried.id.as_str()))
        .unwrap();
    assert!(!carried_status.unapplied);
    assert_eq!(carried_status.changed_files, 0);
    // The user's index and files are as they were.
    assert_eq!(
        fs::read_to_string(h.origin().join("b.txt")).unwrap(),
        "bee, edited\n"
    );
    assert!(git(&h.origin(), &["diff", "--cached", "--name-only"]).is_empty());
}

#[tokio::test]
async fn applying_merges_into_the_main_folder_without_touching_other_changes() {
    let h = Harness::new(true, PermissionMode::Ask).await;
    // A file with Windows line endings that the attempt does not touch.
    fs::write(h.origin().join("crlf.txt"), "x\r\ny\r\n").unwrap();
    git(&h.origin(), &["add", "crlf.txt"]);
    git(&h.origin(), &["commit", "-q", "-m", "crlf"]);
    let head_before = git(&h.origin(), &["rev-parse", "HEAD"]);
    let child = h.isolated_child(false).await;
    let copy = PathBuf::from(&child.project_path);
    fs::write(copy.join("a.txt"), "one\ntwo, better\nthree\n").unwrap();
    fs::write(copy.join("added.txt"), "added\n").unwrap();
    fs::remove_file(copy.join("b.txt")).unwrap();
    // Meanwhile the user changes another file in the main folder.
    fs::write(h.origin().join("mine.txt"), "my own work\n").unwrap();

    let id = h.workspaces().await[0].workspace.id.clone();
    let ResponseData::WorkspaceDiff { diff } = ok(
        &h.app,
        Command::GetWorkspaceDiff {
            workspace_id: id.clone(),
        },
    )
    .await
    else {
        panic!("expected a diff")
    };
    let mut paths: Vec<&str> = diff.files.iter().map(|f| f.path.as_str()).collect();
    paths.sort();
    assert_eq!(paths, ["a.txt", "added.txt", "b.txt"]);
    assert!(diff.patch.contains("+two, better"));

    match h.apply(&id, false).await {
        ApplyOutcome::Applied {
            files,
            conflicts,
            skipped,
        } => {
            assert_eq!(files, ["a.txt", "added.txt", "b.txt"]);
            assert!(conflicts.is_empty() && skipped.is_empty());
        }
        other => panic!("unexpected {other:?}"),
    }
    let origin = h.origin();
    assert_eq!(
        fs::read_to_string(origin.join("a.txt")).unwrap(),
        "one\ntwo, better\nthree\n"
    );
    assert_eq!(
        fs::read_to_string(origin.join("added.txt")).unwrap(),
        "added\n"
    );
    assert!(!origin.join("b.txt").exists());
    assert_eq!(
        fs::read_to_string(origin.join("mine.txt")).unwrap(),
        "my own work\n"
    );
    assert_eq!(fs::read(origin.join("crlf.txt")).unwrap(), b"x\r\ny\r\n");
    // Not committed: HEAD, the index and branches are the user's.
    assert_eq!(git(&origin, &["rev-parse", "HEAD"]), head_before);
    assert!(git(&origin, &["diff", "--cached", "--name-only"]).is_empty());
    // Applied: deleting no longer loses anything, and the branch keeps the history.
    let status = &h.workspaces().await[0];
    assert!(!status.unapplied);
    let branch = status.workspace.branch.clone().unwrap();
    ok(
        &h.app,
        Command::DeleteWorkspace {
            workspace_id: id,
            force: false,
        },
    )
    .await;
    assert!(git(&origin, &["branch", "--list", &branch]).contains(&branch));
}

#[tokio::test]
async fn conflicts_are_reported_and_nothing_is_written_unless_asked() {
    let h = Harness::new(true, PermissionMode::Ask).await;
    let child = h.isolated_child(false).await;
    let copy = PathBuf::from(&child.project_path);
    fs::write(copy.join("a.txt"), "one\ntwo from the copy\nthree\n").unwrap();
    fs::write(copy.join("b.txt"), "bee from the copy\n").unwrap();
    fs::write(h.origin().join("a.txt"), "one\ntwo from the user\nthree\n").unwrap();
    let id = h.workspaces().await[0].workspace.id.clone();

    assert_eq!(
        h.apply(&id, false).await,
        ApplyOutcome::Conflicts {
            files: vec!["a.txt".into()]
        }
    );
    assert_eq!(
        fs::read_to_string(h.origin().join("a.txt")).unwrap(),
        "one\ntwo from the user\nthree\n"
    );
    assert_eq!(
        fs::read_to_string(h.origin().join("b.txt")).unwrap(),
        "bee\n"
    );
    assert!(h.workspaces().await[0].unapplied);

    match h.apply(&id, true).await {
        ApplyOutcome::Applied {
            files, conflicts, ..
        } => {
            assert_eq!(files, ["a.txt", "b.txt"]);
            assert_eq!(conflicts, ["a.txt"]);
        }
        other => panic!("unexpected {other:?}"),
    }
    let merged = fs::read_to_string(h.origin().join("a.txt")).unwrap();
    assert!(merged.contains("<<<<<<<") && merged.contains("two from the user"));
    assert!(merged.contains("two from the copy"));
    assert_eq!(
        fs::read_to_string(h.origin().join("b.txt")).unwrap(),
        "bee from the copy\n"
    );
}

#[tokio::test]
async fn a_folder_without_git_gets_a_plain_copy_without_heavy_folders() {
    let h = Harness::new(false, PermissionMode::Ask).await;
    let modules = h.origin().join("node_modules").join("pkg");
    fs::create_dir_all(&modules).unwrap();
    fs::write(modules.join("index.js"), "module").unwrap();
    fs::create_dir_all(h.origin().join("src")).unwrap();
    fs::write(h.origin().join("src").join("main.rs"), "fn main() {}\n").unwrap();
    let child = h.isolated_child(false).await;
    let copy = PathBuf::from(&child.project_path);
    assert!(copy.join("src").join("main.rs").exists());
    assert!(!copy.join("node_modules").exists());
    let status = &h.workspaces().await[0];
    assert_eq!(status.workspace.kind, WorkspaceKind::Copy);
    assert!(!status.unapplied);

    // An install in the copy is not a change; an edit is.
    fs::create_dir_all(copy.join("node_modules").join("other")).unwrap();
    fs::write(copy.join("node_modules").join("other").join("x.js"), "x").unwrap();
    fs::write(
        copy.join("src").join("main.rs"),
        "fn main() { println!(\"hi\"); }\n",
    )
    .unwrap();
    fs::write(copy.join("a.txt"), "one\r\ntwo\r\n").unwrap();
    fs::write(h.origin().join("b.txt"), "bee, mine\n").unwrap();
    let id = status.workspace.id.clone();
    match h.apply(&id, false).await {
        ApplyOutcome::Applied { files, .. } => assert_eq!(files, ["a.txt", "src/main.rs"]),
        other => panic!("unexpected {other:?}"),
    }
    assert_eq!(
        fs::read_to_string(h.origin().join("src").join("main.rs")).unwrap(),
        "fn main() { println!(\"hi\"); }\n"
    );
    // Bytes as they were written, line endings included.
    assert_eq!(
        fs::read(h.origin().join("a.txt")).unwrap(),
        b"one\r\ntwo\r\n"
    );
    assert_eq!(
        fs::read_to_string(h.origin().join("b.txt")).unwrap(),
        "bee, mine\n"
    );
    assert!(modules.join("index.js").exists());
    assert!(!h.origin().join("node_modules").join("other").exists());

    ok(
        &h.app,
        Command::DeleteWorkspace {
            workspace_id: id,
            force: false,
        },
    )
    .await;
    assert!(!copy.exists());
    assert!(!PathBuf::from(format!("{}.git", copy.display())).exists());
}

#[tokio::test]
async fn build_output_of_an_idle_copy_is_given_back() {
    let h = Harness::new(false, PermissionMode::Ask).await;
    fs::create_dir_all(h.origin().join("src")).unwrap();
    fs::write(
        h.origin().join("src").join("main.rs"),
        "fn main() {}
",
    )
    .unwrap();
    let child = h.isolated_child(false).await;
    let copy = PathBuf::from(&child.project_path);
    let target = copy.join("target");
    fs::create_dir_all(target.join("debug")).unwrap();
    fs::write(
        target.join("CACHEDIR.TAG"),
        "Signature: 8a477f597d28d172789f06886806bc55
",
    )
    .unwrap();
    fs::write(target.join("debug").join("app.exe"), vec![0u8; 4096]).unwrap();
    // Not idle long enough: nothing goes.
    assert_eq!(h.app.clean_idle_builds(u64::MAX).await.unwrap(), 0);
    assert!(target.exists());
    // Idle: the build output goes, the work stays.
    assert!(h.app.clean_idle_builds(0).await.unwrap() >= 4096);
    assert!(!target.exists());
    assert!(copy.join("src").join("main.rs").exists());
}

#[tokio::test]
async fn the_agent_in_a_copy_may_edit_only_inside_it() {
    let mut h = Harness::new(true, PermissionMode::AcceptEdits).await;
    let child = h.isolated_child(false).await;
    let outside = h.origin().join("a.txt").to_string_lossy().into_owned();
    h.mock.push_for(
        "child-a",
        call(
            "w1",
            "write_file",
            json!({ "path": "inside.txt", "content": "ok\n" }),
        ),
    );
    h.mock.push_for(
        "child-a",
        call(
            "w2",
            "write_file",
            json!({ "path": outside, "content": "overwritten\n" }),
        ),
    );
    h.mock.push_for("child-a", Reply::text("Done."));
    ok(
        &h.app,
        Command::SendMessage {
            session_id: child.id.clone(),
            text: "Write the files".into(),
            delivery: None,
        },
    )
    .await;
    let child_id = child.id.clone();
    let (_, event) = h
        .until(|id, e| id == child_id && matches!(e, Event::PermissionRequested { .. }))
        .await;
    let Event::PermissionRequested { request } = event else {
        unreachable!()
    };
    // The edit inside the copy ran without asking; the one in the main folder asks.
    assert!(Path::new(&child.project_path).join("inside.txt").exists());
    assert_eq!(request.call_id, "w2");
    assert!(request
        .path
        .as_deref()
        .unwrap_or_default()
        .ends_with("a.txt"));
    ok(
        &h.app,
        Command::ResolvePermission {
            session_id: child.id.clone(),
            request_id: request.request_id.clone(),
            decision: PermissionDecision::Deny,
        },
    )
    .await;
    let child_id = child.id.clone();
    h.until(|id, e| {
        id == child_id
            && matches!(
                e,
                Event::TurnFinished {
                    reason: TurnEnd::Finished,
                    ..
                }
            )
    })
    .await;
    assert_eq!(
        fs::read_to_string(h.origin().join("a.txt")).unwrap(),
        "one\ntwo\nthree\n"
    );
}

#[tokio::test]
async fn a_copy_uses_the_delegation_settings_of_its_project() {
    let h = Harness::new(true, PermissionMode::Ask).await;
    let child = h.isolated_child(false).await;
    let origin = h.origin().to_string_lossy().into_owned();
    // Rules are listed by project: a copy adds to and reads from its project's rules.
    let ResponseData::DelegationSettings { settings, .. } = ok(
        &h.app,
        Command::GetDelegationSettings {
            project_path: Some(child.project_path.clone()),
        },
    )
    .await
    else {
        panic!("expected settings")
    };
    assert_eq!(settings.max_depth, 2);
    let mut own = settings.clone();
    own.max_depth = 1;
    ok(
        &h.app,
        Command::SetDelegationSettings {
            project_path: Some(origin),
            settings: own,
        },
    )
    .await;
    let ResponseData::DelegationSettings {
        settings,
        project_specific,
    } = ok(
        &h.app,
        Command::GetDelegationSettings {
            project_path: Some(child.project_path.clone()),
        },
    )
    .await
    else {
        panic!("expected settings")
    };
    assert!(project_specific);
    assert_eq!(settings.max_depth, 1);
}

#[tokio::test]
async fn leftover_copies_are_listed_and_only_those_without_changes_are_deleted() {
    let h = Harness::new(true, PermissionMode::Ask).await;
    let gone = h.isolated_child(false).await;
    let unknown = h.data.path().join("workspaces").join("strayfolder");
    fs::create_dir_all(&unknown).unwrap();
    fs::write(unknown.join("work.txt"), "maybe important").unwrap();
    // A copy whose folder was removed by hand.
    let tree = PathBuf::from(&gone.project_path);
    git(
        &h.origin(),
        &["worktree", "remove", "--force", &tree.to_string_lossy()],
    );

    let ResponseData::Workspaces { workspaces } = ok(&h.app, Command::ListOrphanWorkspaces).await
    else {
        panic!("expected copies")
    };
    assert_eq!(workspaces.len(), 2);
    let ResponseData::Cleaned { deleted, kept } = ok(&h.app, Command::CleanOrphanWorkspaces).await
    else {
        panic!("expected a report")
    };
    assert_eq!(deleted.len(), 1);
    assert_eq!(kept, ["strayfolder"]);
    assert!(unknown.join("work.txt").exists());
    assert!(h.workspaces().await.is_empty());
    // The user may still delete the unknown folder.
    ok(
        &h.app,
        Command::DeleteWorkspace {
            workspace_id: "strayfolder".into(),
            force: true,
        },
    )
    .await;
    assert!(!unknown.exists());
}

#[tokio::test]
async fn attempts_run_in_their_own_copies_are_checked_and_one_is_applied() {
    let mut h = Harness::new(true, PermissionMode::AcceptEdits).await;
    for (model, text) in [("child-a", "alpha\n"), ("child-b", "beta\n")] {
        h.mock.push_for(
            model,
            call(
                "w",
                "write_file",
                json!({ "path": "answer.txt", "content": text }),
            ),
        );
        h.mock
            .push_for(model, Reply::text(&format!("Wrote {}", text.trim())));
    }
    let check = if cfg!(windows) {
        "if (Test-Path answer.txt) { exit 0 } else { exit 3 }"
    } else {
        "test -f answer.txt"
    };
    let ResponseData::AttemptGroup { group } = ok(
        &h.app,
        Command::StartAttempts {
            session_id: h.parent.clone(),
            task: "Write answer.txt".into(),
            count: 2,
            check_command: Some(check.into()),
            targets: vec![target("child-a"), target("child-b")],
            carry_changes: false,
            delete_others: true,
        },
    )
    .await
    else {
        panic!("expected a group")
    };
    assert_eq!(group.attempts.len(), 2);
    let parent = h.parent.clone();
    let group = loop {
        let (_, event) = h
            .until(|id, e| id == parent && matches!(e, Event::AttemptsUpdated { .. }))
            .await;
        let Event::AttemptsUpdated { group } = event else {
            unreachable!()
        };
        if group
            .attempts
            .iter()
            .all(|a| a.state == AttemptState::Done && a.check.is_some())
        {
            break group;
        }
    };
    for attempt in &group.attempts {
        let check = attempt.check.as_ref().unwrap();
        assert!(check.passed, "{check:?}");
        let diff = attempt.diff.as_ref().unwrap();
        assert_eq!(diff.files.len(), 1);
        assert!(attempt.report.as_deref().unwrap().starts_with("Wrote"));
    }
    let beta = attempt_with(&group, "beta");
    let alpha = attempt_with(&group, "alpha");
    let ResponseData::Applied { outcome } = ok(
        &h.app,
        Command::ApplyAttempt {
            group_id: group.id.clone(),
            workspace_id: beta.clone(),
            with_conflicts: false,
        },
    )
    .await
    else {
        panic!("expected an outcome")
    };
    assert!(matches!(outcome, ApplyOutcome::Applied { .. }));
    assert_eq!(
        fs::read_to_string(h.origin().join("answer.txt")).unwrap(),
        "beta\n"
    );
    let left: Vec<String> = h
        .workspaces()
        .await
        .into_iter()
        .map(|s| s.workspace.id)
        .collect();
    assert_eq!(left, std::slice::from_ref(&beta));
    assert!(!left.contains(&alpha));
    let ResponseData::AttemptGroups { groups } = ok(
        &h.app,
        Command::ListAttempts {
            session_id: h.parent.clone(),
        },
    )
    .await
    else {
        panic!("expected groups")
    };
    assert_eq!(groups[0].applied.as_deref(), Some(beta.as_str()));
    // The deleted attempt's session has no folder any more: it refuses new work.
    let alpha_session = group
        .attempts
        .iter()
        .find(|a| a.workspace_id == alpha)
        .unwrap()
        .session_id
        .clone();
    let refused = h
        .app
        .handle(Command::SendMessage {
            session_id: alpha_session,
            text: "Go on".into(),
            delivery: None,
        })
        .await
        .unwrap_err();
    assert!(refused.contains("deleted"), "{refused}");
    // The applied copy holds nothing new: it is offered for clean-up.
    let ResponseData::Workspaces { workspaces } = ok(&h.app, Command::ListOrphanWorkspaces).await
    else {
        panic!("expected copies")
    };
    assert_eq!(workspaces.len(), 1);
    assert_eq!(workspaces[0].workspace.id, beta);
    assert!(!workspaces[0].unapplied);
}

#[tokio::test]
async fn a_remark_sends_a_finished_attempt_back_to_work_in_its_copy() {
    let mut h = Harness::new(true, PermissionMode::AcceptEdits).await;
    h.mock.push_for(
        "child-a",
        call(
            "w",
            "write_file",
            json!({ "path": "answer.txt", "content": "alpha
" }),
        ),
    );
    h.mock.push_for("child-a", Reply::text("Wrote alpha"));
    h.mock.push_for(
        "child-b",
        call(
            "w",
            "write_file",
            json!({ "path": "answer.txt", "content": "beta
" }),
        ),
    );
    h.mock.push_for("child-b", Reply::text("Wrote beta"));
    let ResponseData::AttemptGroup { group } = ok(
        &h.app,
        Command::StartAttempts {
            session_id: h.parent.clone(),
            task: "Write answer.txt".into(),
            count: 2,
            check_command: None,
            targets: vec![target("child-a"), target("child-b")],
            carry_changes: false,
            delete_others: false,
        },
    )
    .await
    else {
        panic!("expected a group")
    };
    let parent = h.parent.clone();
    let finished = |e: &Event| matches!(e, Event::AttemptsUpdated { group } if group.attempts.iter().all(|a| a.state == AttemptState::Done && a.diff.is_some()));
    let (_, event) = h.until(|id, e| id == parent && finished(e)).await;
    let Event::AttemptsUpdated { group: done } = event else {
        unreachable!()
    };
    let workspace_id = attempt_with(&done, "alpha");
    h.mock.push_for(
        "child-a",
        call(
            "w2",
            "write_file",
            json!({ "path": "answer.txt", "content": "gamma
" }),
        ),
    );
    h.mock.push_for("child-a", Reply::text("Wrote gamma"));
    let empty = h
        .app
        .handle(Command::ReviseAttempt {
            group_id: group.id.clone(),
            workspace_id: workspace_id.clone(),
            note: "  ".into(),
        })
        .await
        .unwrap_err();
    assert!(empty.contains("change"), "{empty}");
    ok(
        &h.app,
        Command::ReviseAttempt {
            group_id: group.id.clone(),
            workspace_id: workspace_id.clone(),
            note: "Make it gamma".into(),
        },
    )
    .await;
    h.until(|id, e| id == parent && matches!(e, Event::AttemptsUpdated { group } if group.attempts.iter().any(|a| a.state == AttemptState::Running)))
        .await;
    let (_, event) = h.until(|id, e| id == parent && finished(e)).await;
    let Event::AttemptsUpdated { group: revised } = event else {
        unreachable!()
    };
    let attempt = revised
        .attempts
        .iter()
        .find(|a| a.workspace_id == workspace_id)
        .unwrap();
    assert_eq!(attempt.report.as_deref(), Some("Wrote gamma"));
    assert!(attempt.diff.as_ref().unwrap().patch.contains("gamma"));
    let copy = h
        .workspaces()
        .await
        .into_iter()
        .find(|s| s.workspace.id == workspace_id)
        .unwrap();
    assert_eq!(
        fs::read_to_string(Path::new(&copy.workspace.path).join("answer.txt")).unwrap(),
        "gamma
"
    );
    // The main folder is untouched until the user applies the attempt.
    assert!(!h.origin().join("answer.txt").exists());
}

fn attempt_with(group: &AttemptGroup, word: &str) -> String {
    group
        .attempts
        .iter()
        .find(|a| a.diff.as_ref().unwrap().patch.contains(word))
        .map(|a| a.workspace_id.clone())
        .unwrap()
}

#[tokio::test]
async fn auto_mode_reads_git_queries_in_a_copy_as_safe_and_still_asks_for_a_push() {
    use henia_core::auto::{classify_command, Class};
    let h = Harness::new(true, PermissionMode::Auto).await;
    let child = h.isolated_child(false).await;
    let copy = PathBuf::from(&child.project_path);
    assert!(matches!(
        classify_command("git status", &copy, &[]),
        Class::Safe(_)
    ));
    assert!(matches!(
        classify_command("git push", &copy, &[]),
        Class::Risky(_)
    ));
    // A linked worktree Henia did not make still fails closed.
    let other = h.data.path().join("by-hand");
    git(
        &h.origin(),
        &["worktree", "add", "-q", &other.to_string_lossy()],
    );
    assert!(matches!(
        classify_command("git status", &other, &[]),
        Class::Unclear(_)
    ));
    // And so does a Henia copy whose `.git` was pointed elsewhere.
    fs::write(copy.join(".git"), "gitdir: C:/elsewhere\n").unwrap();
    assert!(matches!(
        classify_command("git status", &copy, &[]),
        Class::Unclear(_)
    ));
    // Henia's own git work in the copy never reads that file.
    fs::write(copy.join("a.txt"), "changed\n").unwrap();
    let id = h.workspaces().await[0].workspace.id.clone();
    let ResponseData::WorkspaceDiff { diff } =
        ok(&h.app, Command::GetWorkspaceDiff { workspace_id: id }).await
    else {
        panic!("expected a diff")
    };
    assert_eq!(diff.files.len(), 1);
}

#[tokio::test]
async fn a_child_in_a_copy_asks_before_leaving_it_even_under_full_access() {
    let mut h = Harness::new(true, PermissionMode::FullAccess).await;
    let child = h.isolated_child(false).await;
    assert_eq!(child.permission_mode, PermissionMode::Auto);
    let outside = h.origin().join("b.txt").to_string_lossy().into_owned();
    h.mock.push_for(
        "child-a",
        call(
            "w1",
            "write_file",
            json!({ "path": outside, "content": "overwritten\n" }),
        ),
    );
    h.mock.push_for("child-a", Reply::text("Done."));
    ok(
        &h.app,
        Command::SendMessage {
            session_id: child.id.clone(),
            text: "Write it".into(),
            delivery: None,
        },
    )
    .await;
    let child_id = child.id.clone();
    let (_, event) = h
        .until(|id, e| id == child_id && matches!(e, Event::PermissionRequested { .. }))
        .await;
    let Event::PermissionRequested { request } = event else {
        unreachable!()
    };
    assert_eq!(request.call_id, "w1");
    ok(
        &h.app,
        Command::ResolvePermission {
            session_id: child.id.clone(),
            request_id: request.request_id,
            decision: PermissionDecision::Deny,
        },
    )
    .await;
    assert_eq!(
        fs::read_to_string(h.origin().join("b.txt")).unwrap(),
        "bee\n"
    );
}

#[tokio::test]
async fn the_delegate_tool_can_give_each_child_its_own_copy() {
    let mut h = Harness::new(true, PermissionMode::AcceptEdits).await;
    h.mock.push_for(
        "parent",
        call(
            "d1",
            "delegate",
            json!({
                "tasks": [{ "task": "Write c.txt", "title": "Writer", "target": "henia:p:child-a" }],
                "isolation": "isolated"
            }),
        ),
    );
    h.mock.push_for("parent", Reply::text("All done."));
    h.mock.push_for(
        "child-a",
        call(
            "w1",
            "write_file",
            json!({ "path": "c.txt", "content": "from the child\n" }),
        ),
    );
    h.mock.push_for("child-a", Reply::text("Wrote c.txt."));
    ok(
        &h.app,
        Command::SendMessage {
            session_id: h.parent.clone(),
            text: "Delegate it".into(),
            delivery: None,
        },
    )
    .await;
    let parent = h.parent.clone();
    let (_, event) = h
        .until(|id, e| {
            id == parent && matches!(e, Event::ToolCallFinished { call_id, .. } if call_id == "d1")
        })
        .await;
    let Event::ToolCallFinished {
        result: henia_protocol::ToolResult::Text { text },
        ..
    } = event
    else {
        panic!("expected a text result")
    };
    assert!(
        text.contains("isolated copy") && text.contains("1 file"),
        "{text}"
    );
    assert!(!h.origin().join("c.txt").exists());
    let list = h.workspaces().await;
    assert_eq!(list.len(), 1);
    assert!(list[0].unapplied);
    let copy = PathBuf::from(&list[0].workspace.path);
    assert_eq!(
        fs::read_to_string(copy.join("c.txt")).unwrap(),
        "from the child\n"
    );
}

#[tokio::test]
async fn applying_with_autocrlf_keeps_line_endings_as_a_checkout_would() {
    let h = Harness::new(true, PermissionMode::Ask).await;
    let origin = h.origin();
    git(&origin, &["config", "core.autocrlf", "true"]);
    // Committed with LF; on disk as a checkout with autocrlf writes it.
    fs::write(origin.join("kept.txt"), "k1\nk2\n").unwrap();
    git(&origin, &["add", "kept.txt"]);
    git(&origin, &["commit", "-q", "-m", "kept"]);
    fs::remove_file(origin.join("kept.txt")).unwrap();
    git(&origin, &["checkout", "--", "kept.txt"]);
    let kept_before = fs::read(origin.join("kept.txt")).unwrap();
    let child = h.isolated_child(false).await;
    let copy = PathBuf::from(&child.project_path);
    // Git writes CRLF with this setting on every system, not only on Windows.
    let eol = "\r\n";
    fs::write(
        copy.join("a.txt"),
        format!("one{eol}two, better{eol}three{eol}"),
    )
    .unwrap();
    let id = h.workspaces().await[0].workspace.id.clone();
    assert!(matches!(
        h.apply(&id, false).await,
        ApplyOutcome::Applied { .. }
    ));
    assert_eq!(fs::read(origin.join("kept.txt")).unwrap(), kept_before);
    assert_eq!(
        fs::read_to_string(origin.join("a.txt")).unwrap(),
        format!("one{eol}two, better{eol}three{eol}")
    );
}

/// The data folder moved to another drive (by Henia, or by hand and then opened): the
/// copies and the sessions working in them are used from the new place, not the old one.
#[tokio::test]
async fn copies_follow_a_moved_data_folder() {
    let h = Harness::new(false, PermissionMode::Ask).await;
    let child = h.isolated_child(false).await;
    let id = h.workspaces().await[0].workspace.id.clone();
    fs::write(Path::new(&child.project_path).join("a.txt"), "changed\n").unwrap();
    h.app.close().await;
    let place = tempfile::tempdir().unwrap();
    let to = place.path().join("Henia");
    henia_core::relocate::copy_data(h.data.path(), &to, None, &mut |_, _| Ok(())).unwrap();
    let moved = App::open(&DataDir {
        path: to.clone(),
        portable: true,
    })
    .unwrap();
    let ResponseData::Workspaces { workspaces } = ok(
        &moved,
        Command::ListWorkspaces {
            session_id: Some(h.parent.clone()),
        },
    )
    .await
    else {
        panic!("expected copies")
    };
    let copy = to.join("workspaces").join(&id);
    assert_eq!(PathBuf::from(&workspaces[0].workspace.path), copy);
    assert!(workspaces[0].unapplied);
    let ResponseData::Session { session } = ok(
        &moved,
        Command::GetSession {
            session_id: child.id.clone(),
        },
    )
    .await
    else {
        panic!("expected the session")
    };
    assert_eq!(PathBuf::from(&session.info.project_path), copy);
    moved.close().await;
}
