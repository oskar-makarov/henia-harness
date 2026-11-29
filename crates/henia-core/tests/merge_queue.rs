//! The merge queue with real temporary git repositories: clean merges in order, conflicts
//! only in generated files made again, a red verify that stops only its item, a conflict
//! in a source file that waits for a decision and is resolved by the user or the agent,
//! and the ways the merge lands on the target branch. Needs git 2.40 or newer.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command as Process;
use std::sync::Arc;
use std::time::Duration;

use henia_core::data::DataDir;
use henia_core::App;
use henia_protocol::{
    Command, Event, MergeItem, MergeQueuedBy, MergeResolver, MergeState, PermissionMode,
    ProviderInput, ProviderKind, ResponseData, RunTarget, SessionInfo,
};
use henia_provider::mock::{MockServer, Reply};
use serde_json::json;
use tempfile::TempDir;
use tokio::sync::broadcast::Receiver;

struct Harness {
    app: Arc<App>,
    events: Receiver<(String, Event)>,
    mock: MockServer,
    parent: String,
    project: TempDir,
    _data: TempDir,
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

fn commit_all(dir: &Path, message: &str) {
    git(dir, &["add", "-A"]);
    git(dir, &["commit", "-q", "-m", message]);
}

fn target(model: &str) -> RunTarget {
    RunTarget::Henia {
        provider_id: "p".into(),
        model: model.into(),
    }
}

const LOCK: &str = "[lock]\n\tversion = 1\n";

impl Harness {
    /// A repository on `main` with `a.txt`, `b.txt`, a generated `gen.lock` and the queue's
    /// rules in `.henia/merge.json`.
    async fn new(verify: &str) -> Self {
        let mock = MockServer::start(Vec::new()).await;
        mock.set_models(json!({ "data": [{ "id": "parent" }, { "id": "child" }] }));
        let data = tempfile::tempdir().unwrap();
        let project = tempfile::tempdir().unwrap();
        let root = project.path();
        fs::write(root.join("a.txt"), "one\ntwo\nthree\n").unwrap();
        fs::write(root.join("b.txt"), "bee\n").unwrap();
        fs::write(root.join("gen.lock"), LOCK).unwrap();
        fs::create_dir_all(root.join(".henia")).unwrap();
        let config = json!({
            "verify": verify,
            "generated": [{ "paths": ["gen.lock"], "command": "git config --file gen.lock lock.regenerated true" }]
        });
        fs::write(root.join(".henia/merge.json"), config.to_string()).unwrap();
        git(root, &["init", "-q", "-b", "main"]);
        git(root, &["config", "user.name", "Test"]);
        git(root, &["config", "user.email", "test@example.test"]);
        git(root, &["config", "core.autocrlf", "false"]);
        commit_all(root, "start");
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
            project_path: root.to_string_lossy().into_owned(),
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
                mode: PermissionMode::FullAccess,
            },
        )
        .await;
        Self {
            app,
            events,
            mock,
            parent,
            project,
            _data: data,
        }
    }

    fn origin(&self) -> PathBuf {
        self.project.path().to_path_buf()
    }

    /// An isolated subsession whose copy holds `files`.
    async fn child_with(&self, files: &[(&str, &str)]) -> SessionInfo {
        let command = Command::CreateIsolatedSubsession {
            parent_id: self.parent.clone(),
            target: Some(target("child")),
            carry_changes: false,
        };
        let ResponseData::Session { session } = ok(&self.app, command).await else {
            panic!("expected a session")
        };
        for (path, text) in files {
            fs::write(Path::new(&session.info.project_path).join(path), text).unwrap();
        }
        session.info
    }

    async fn queue(&self, child: &SessionInfo, target: Option<&str>) -> MergeItem {
        let command = Command::QueueMerge {
            workspace_id: child.workspace_id.clone().unwrap(),
            target: target.map(str::to_string),
        };
        let ResponseData::MergeItem { item } = ok(&self.app, command).await else {
            panic!("expected an item")
        };
        item
    }

    async fn list(&self) -> Vec<MergeItem> {
        let command = Command::ListMergeQueue {
            session_id: Some(self.parent.clone()),
        };
        let ResponseData::MergeQueue { items, .. } = ok(&self.app, command).await else {
            panic!("expected the queue")
        };
        items
    }

    /// Waits until the item reaches one of the states that end a merge.
    async fn settled(&mut self, id: &str) -> MergeItem {
        self.until_state(
            id,
            &[MergeState::Merged, MergeState::Failed, MergeState::Conflict],
        )
        .await
    }

    async fn until_state(&mut self, id: &str, states: &[MergeState]) -> MergeItem {
        loop {
            let (_, event) = tokio::time::timeout(Duration::from_secs(120), self.events.recv())
                .await
                .expect("timed out waiting for the merge queue")
                .expect("event channel closed");
            if let Event::MergeUpdated { item } = event {
                if item.id == id && states.contains(&item.state) {
                    return item;
                }
            }
        }
    }
}

fn read(dir: &Path, file: &str) -> String {
    fs::read_to_string(dir.join(file)).unwrap_or_default()
}

#[tokio::test]
async fn clean_branches_merge_in_order_and_the_main_folder_follows() {
    let mut h = Harness::new("git --version").await;
    let first = h.child_with(&[("a.txt", "one\ntwo\nthree\nfour\n")]).await;
    let second = h.child_with(&[("c.txt", "sea\n")]).await;
    let one = h.queue(&first, None).await;
    let two = h.queue(&second, None).await;
    assert_eq!(one.target, "main");
    assert_eq!(one.queued_by, MergeQueuedBy::User);

    let one = h.settled(&one.id).await;
    assert_eq!(one.state, MergeState::Merged, "{:?}", one.log);
    let verify = one.verify.as_ref().expect("the verify ran");
    assert!(verify.passed && verify.command == "git --version");
    let two = h.settled(&two.id).await;
    assert_eq!(two.state, MergeState::Merged, "{:?}", two.log);

    // Both are on main, as merge commits in the order they were queued, and the folder
    // where main is checked out has them.
    let origin = h.origin();
    assert_eq!(read(&origin, "a.txt"), "one\ntwo\nthree\nfour\n");
    assert_eq!(read(&origin, "c.txt"), "sea\n");
    assert_eq!(git(&origin, &["status", "--porcelain"]), "");
    let tip = git(&origin, &["rev-parse", "HEAD"]);
    assert_eq!(Some(tip.clone()), two.commit);
    assert_eq!(
        git(&origin, &["rev-parse", "HEAD^1"]),
        one.commit.clone().unwrap()
    );
    let parents = git(&origin, &["log", "-1", "--format=%P"]);
    assert_eq!(parents.split_whitespace().count(), 2);
    // A merged copy counts as applied: it can be deleted without losing work.
    let ResponseData::Workspaces { workspaces } = ok(
        &h.app,
        Command::ListWorkspaces {
            session_id: Some(h.parent.clone()),
        },
    )
    .await
    else {
        panic!()
    };
    assert!(workspaces.iter().all(|w| !w.unapplied));
}

#[tokio::test]
async fn a_conflict_only_in_generated_files_is_made_again() {
    let mut h = Harness::new("git --version").await;
    let first = h
        .child_with(&[("gen.lock", "[lock]\n\tversion = 2\n")])
        .await;
    let second = h
        .child_with(&[
            ("gen.lock", "[lock]\n\tversion = 3\n"),
            ("b.txt", "bee two\n"),
        ])
        .await;
    let one = h.queue(&first, None).await;
    let two = h.queue(&second, None).await;
    assert_eq!(h.settled(&one.id).await.state, MergeState::Merged);
    let two = h.settled(&two.id).await;
    assert_eq!(two.state, MergeState::Merged, "{:?}", two.log);
    assert_eq!(two.regenerated, vec!["gen.lock".to_string()]);
    assert!(two.conflicts.is_empty());
    let lock = read(&h.origin(), "gen.lock");
    assert!(!lock.contains("<<<<<<<"), "{lock}");
    assert!(
        lock.contains("version = 2") && lock.contains("regenerated = true"),
        "{lock}"
    );
    assert_eq!(read(&h.origin(), "b.txt"), "bee two\n");
}

#[tokio::test]
async fn a_red_verify_stops_only_its_item() {
    // Fails exactly when the merge brings `bad.txt`.
    let mut h = Harness::new("git diff --quiet HEAD -- bad.txt").await;
    let bad = h.child_with(&[("bad.txt", "broken\n")]).await;
    let good = h.child_with(&[("b.txt", "better\n")]).await;
    let bad = h.queue(&bad, None).await;
    let good = h.queue(&good, None).await;
    let bad = h.settled(&bad.id).await;
    assert_eq!(bad.state, MergeState::Failed);
    assert!(bad.verify.as_ref().is_some_and(|v| !v.passed));
    assert!(bad.error.as_deref().unwrap_or_default().contains("verify"));
    let good = h.settled(&good.id).await;
    assert_eq!(good.state, MergeState::Merged, "{:?}", good.log);
    assert!(!h.origin().join("bad.txt").exists());
    assert_eq!(read(&h.origin(), "b.txt"), "better\n");

    // The failed item stays until removed; removing it undoes nothing.
    let removed = h
        .app
        .handle(Command::RemoveMerge {
            item_id: bad.id.clone(),
        })
        .await;
    assert!(removed.is_ok());
    assert!(h.list().await.iter().all(|i| i.id != bad.id));
}

#[tokio::test]
async fn a_source_conflict_waits_and_the_user_resolves_it_in_the_copy() {
    let mut h = Harness::new("git --version").await;
    let first = h.child_with(&[("a.txt", "ONE\ntwo\nthree\n")]).await;
    let second = h.child_with(&[("a.txt", "uno\ntwo\nthree\n")]).await;
    let one = h.queue(&first, None).await;
    let two = h.queue(&second, None).await;
    assert_eq!(h.settled(&one.id).await.state, MergeState::Merged);
    let two = h.settled(&two.id).await;
    assert_eq!(two.state, MergeState::Conflict);
    assert_eq!(two.conflicts, vec!["a.txt".to_string()]);
    // Nothing was guessed: main has the first branch only.
    assert_eq!(read(&h.origin(), "a.txt"), "ONE\ntwo\nthree\n");

    let ResponseData::MergeFiles { root, files } = ok(
        &h.app,
        Command::ResolveMerge {
            item_id: two.id.clone(),
            resolver: MergeResolver::User,
        },
    )
    .await
    else {
        panic!("expected files")
    };
    assert_eq!(files, vec!["a.txt".to_string()]);
    let root = PathBuf::from(root);
    assert_eq!(root, PathBuf::from(&second.project_path));
    let marked = read(&root, "a.txt");
    assert!(marked.contains("<<<<<<<") && marked.contains("uno") && marked.contains("ONE"));

    // Markers left: the retry refuses.
    let early = h
        .app
        .handle(Command::RetryMerge {
            item_id: two.id.clone(),
        })
        .await;
    assert!(early.unwrap_err().contains("markers"));

    fs::write(root.join("a.txt"), "ONE uno\ntwo\nthree\n").unwrap();
    ok(
        &h.app,
        Command::RetryMerge {
            item_id: two.id.clone(),
        },
    )
    .await;
    let two = h
        .until_state(&two.id, &[MergeState::Merged, MergeState::Failed])
        .await;
    assert_eq!(two.state, MergeState::Merged, "{:?}", two.log);
    assert_eq!(read(&h.origin(), "a.txt"), "ONE uno\ntwo\nthree\n");
}

#[tokio::test]
async fn the_agent_resolves_a_source_conflict_with_its_tool() {
    let mut h = Harness::new("git --version").await;
    let first = h.child_with(&[("a.txt", "ONE\ntwo\nthree\n")]).await;
    let second = h.child_with(&[("a.txt", "uno\ntwo\nthree\n")]).await;
    let one = h.queue(&first, None).await;
    let two = h.queue(&second, None).await;
    assert_eq!(h.settled(&one.id).await.state, MergeState::Merged);
    let two = h.settled(&two.id).await;
    assert_eq!(two.state, MergeState::Conflict);

    let arguments = json!({
        "action": "resolve",
        "item_id": two.id,
        "files": [{ "path": "a.txt", "content": "ONE and uno\ntwo\nthree\n" }]
    });
    h.mock.push(Reply::tool_calls(&[(
        "c1",
        "merge_queue",
        &arguments.to_string(),
    )]));
    h.mock.push(Reply::text("Resolved."));
    ok(
        &h.app,
        Command::ResolveMerge {
            item_id: two.id.clone(),
            resolver: MergeResolver::Agent,
        },
    )
    .await;
    let two = h
        .until_state(&two.id, &[MergeState::Merged, MergeState::Failed])
        .await;
    assert_eq!(two.state, MergeState::Merged, "{:?}", two.log);
    assert_eq!(two.resolver, Some(MergeResolver::Agent));
    assert_eq!(read(&h.origin(), "a.txt"), "ONE and uno\ntwo\nthree\n");
    // The agent got the conflicting hunks and both sides' intent.
    let asked = h.mock.requests()[0].body.to_string();
    assert!(
        asked.contains("<<<<<<<") && asked.contains("uno"),
        "{asked}"
    );
    assert!(asked.contains("Intent of"), "{asked}");
}

#[tokio::test]
async fn a_target_checked_out_nowhere_has_its_ref_moved() {
    let mut h = Harness::new("git --version").await;
    git(&h.origin(), &["branch", "release"]);
    let child = h.child_with(&[("b.txt", "for release\n")]).await;
    let item = h.queue(&child, Some("release")).await;
    let item = h.settled(&item.id).await;
    assert_eq!(item.state, MergeState::Merged, "{:?}", item.log);
    assert_eq!(
        git(&h.origin(), &["rev-parse", "release"]),
        item.commit.unwrap()
    );
    // The folder on main is untouched.
    assert_eq!(read(&h.origin(), "b.txt"), "bee\n");
    assert_eq!(git(&h.origin(), &["branch", "--show-current"]), "main");
}

#[tokio::test]
async fn changes_in_the_main_folder_that_would_be_overwritten_stop_the_item() {
    let mut h = Harness::new("git --version").await;
    // The user is editing b.txt in the main folder, without committing.
    fs::write(h.origin().join("b.txt"), "my own edit\n").unwrap();
    let touches = h.child_with(&[("b.txt", "copy edit\n")]).await;
    let other = h.child_with(&[("c.txt", "sea\n")]).await;
    let touches = h.queue(&touches, None).await;
    let other = h.queue(&other, None).await;
    let touches = h.settled(&touches.id).await;
    assert_eq!(touches.state, MergeState::Failed, "{:?}", touches.log);
    assert!(touches.error.unwrap().contains("checked out"));
    assert_eq!(read(&h.origin(), "b.txt"), "my own edit\n");
    // Unrelated uncommitted changes do not stop the next one.
    let other = h.settled(&other.id).await;
    assert_eq!(other.state, MergeState::Merged, "{:?}", other.log);
    assert_eq!(read(&h.origin(), "c.txt"), "sea\n");
    assert_eq!(read(&h.origin(), "b.txt"), "my own edit\n");
}

#[tokio::test]
async fn auto_mode_queues_the_branches_of_finished_children() {
    let mut h = Harness::new("git --version").await;
    ok(
        &h.app,
        Command::SetAutoMerge {
            session_id: h.parent.clone(),
            enabled: true,
        },
    )
    .await;
    let ResponseData::MergeQueue { auto, .. } = ok(
        &h.app,
        Command::ListMergeQueue {
            session_id: Some(h.parent.clone()),
        },
    )
    .await
    else {
        panic!()
    };
    assert!(auto);
    // The child's turn finishes with a change in its copy: queued by itself.
    let child = h.child_with(&[("c.txt", "sea\n")]).await;
    h.mock.push(Reply::text("Done."));
    ok(
        &h.app,
        Command::SendMessage {
            session_id: child.id.clone(),
            text: "go".into(),
            delivery: None,
        },
    )
    .await;
    let queued = loop {
        let (_, event) = tokio::time::timeout(Duration::from_secs(60), h.events.recv())
            .await
            .expect("timed out")
            .expect("closed");
        if let Event::MergeUpdated { item } = event {
            break item;
        }
    };
    assert_eq!(queued.queued_by, MergeQueuedBy::Auto);
    let merged = h.settled(&queued.id).await;
    assert_eq!(merged.state, MergeState::Merged, "{:?}", merged.log);
    assert_eq!(read(&h.origin(), "c.txt"), "sea\n");
}

#[tokio::test]
async fn the_agent_asks_before_it_acts_on_the_queue_and_keeps_to_its_branch() {
    let mut h = Harness::new("git --version").await;
    ok(
        &h.app,
        Command::SetPermissionMode {
            session_id: h.parent.clone(),
            mode: PermissionMode::Ask,
        },
    )
    .await;
    git(&h.origin(), &["branch", "release"]);
    let child = h.child_with(&[("c.txt", "sea\n")]).await;
    let workspace_id = child.workspace_id.clone().unwrap();
    // Another target than the folder's branch is refused; then the user is asked.
    let elsewhere = json!({ "action": "add", "workspace_id": workspace_id, "target": "release" });
    let here = json!({ "action": "add", "workspace_id": workspace_id });
    h.mock.push(Reply::tool_calls(&[(
        "c1",
        "merge_queue",
        &elsewhere.to_string(),
    )]));
    h.mock.push(Reply::tool_calls(&[(
        "c2",
        "merge_queue",
        &here.to_string(),
    )]));
    h.mock.push(Reply::text("Not queued."));
    ok(
        &h.app,
        Command::SendMessage {
            session_id: h.parent.clone(),
            text: "queue it".into(),
            delivery: None,
        },
    )
    .await;
    let parent = h.parent.clone();
    let request = loop {
        let (id, event) = tokio::time::timeout(Duration::from_secs(60), h.events.recv())
            .await
            .expect("timed out")
            .expect("closed");
        if let Event::PermissionRequested { request } = event {
            assert_eq!(id, parent);
            break request;
        }
    };
    assert_eq!(request.tool, "merge_queue");
    assert_eq!(request.call_id, "c2", "the refused target never asked");
    assert!(request.command.unwrap().contains("verify"));
    ok(
        &h.app,
        Command::ResolvePermission {
            session_id: parent.clone(),
            request_id: request.request_id,
            decision: henia_protocol::PermissionDecision::Deny,
        },
    )
    .await;
    loop {
        let (id, event) = tokio::time::timeout(Duration::from_secs(60), h.events.recv())
            .await
            .expect("timed out")
            .expect("closed");
        if id == parent && matches!(event, Event::TurnFinished { .. }) {
            break;
        }
    }
    assert!(h.list().await.is_empty(), "nothing was queued");
    let sent = h.mock.requests()[1].body.to_string();
    assert!(sent.contains("branch of the project folder"), "{sent}");
}

#[test]
fn branches_still_waiting_merge_after_henia_starts_again() {
    let runtime = || {
        tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .unwrap()
    };
    // Henia runs: the user's own edit of b.txt stops the merge, and Henia closes.
    let first = runtime();
    let (data, project, id) = first.block_on(async {
        let mut h = Harness::new("git --version").await;
        fs::write(h.origin().join("b.txt"), "my own edit\n").unwrap();
        let child = h.child_with(&[("b.txt", "copy edit\n")]).await;
        let item = h.queue(&child, None).await;
        assert_eq!(h.settled(&item.id).await.state, MergeState::Failed);
        let Harness { project, _data, .. } = h;
        (_data, project, item.id)
    });
    drop(first);

    // While it is closed the user drops the edit, and the item is back in line.
    git(project.path(), &["checkout", "--", "b.txt"]);
    {
        let store = henia_core::store::Store::open(&data.path().join("henia.db")).unwrap();
        let mut items: Vec<serde_json::Value> = store.json_setting("merge_queue").unwrap().unwrap();
        items[0]["state"] = json!("waiting");
        items[0]["error"] = serde_json::Value::Null;
        store.set_json_setting("merge_queue", &items).unwrap();
    }

    // The next start picks it up without anyone queuing anything.
    let second = runtime();
    second.block_on(async {
        let app = App::open(&DataDir {
            path: data.path().to_path_buf(),
            portable: true,
        })
        .unwrap();
        let mut events = app.subscribe();
        let merged = loop {
            let (_, event) = tokio::time::timeout(Duration::from_secs(120), events.recv())
                .await
                .expect("the waiting branch was not merged")
                .expect("closed");
            if let Event::MergeUpdated { item } = event {
                if item.id == id && item.state == MergeState::Merged {
                    break item;
                }
            }
        };
        assert!(merged.commit.is_some());
        assert_eq!(read(project.path(), "b.txt"), "copy edit\n");
    });
}

#[tokio::test]
async fn markers_from_a_target_that_moved_are_not_committed() {
    let mut h = Harness::new("git --version").await;
    let first = h.child_with(&[("a.txt", "ONE\ntwo\nthree\n")]).await;
    let second = h
        .child_with(&[("a.txt", "uno\ntwo\nthree\n"), ("b.txt", "bee mine\n")])
        .await;
    let one = h.queue(&first, None).await;
    let two = h.queue(&second, None).await;
    assert_eq!(h.settled(&one.id).await.state, MergeState::Merged);
    let two = h.settled(&two.id).await;
    assert_eq!(two.conflicts, vec!["a.txt".to_string()]);
    // The target moves on and now conflicts with b.txt as well.
    let third = h.child_with(&[("b.txt", "bee theirs\n")]).await;
    let three = h.queue(&third, None).await;
    assert_eq!(h.settled(&three.id).await.state, MergeState::Merged);

    let ResponseData::MergeFiles { root, .. } = ok(
        &h.app,
        Command::ResolveMerge {
            item_id: two.id.clone(),
            resolver: MergeResolver::User,
        },
    )
    .await
    else {
        panic!("expected files")
    };
    let root = PathBuf::from(root);
    assert!(read(&root, "b.txt").contains("<<<<<<<"));
    // Only the file the queue first named is fixed.
    fs::write(root.join("a.txt"), "ONE uno\ntwo\nthree\n").unwrap();
    let retried = h
        .app
        .handle(Command::RetryMerge {
            item_id: two.id.clone(),
        })
        .await;
    if retried.is_ok() {
        let two = h
            .until_state(&two.id, &[MergeState::Merged, MergeState::Failed])
            .await;
        panic!(
            "retried with markers in b.txt: {:?}, main b.txt = {:?}",
            two.state,
            read(&h.origin(), "b.txt")
        );
    }
    assert!(retried.unwrap_err().contains("b.txt"));
    assert_eq!(read(&h.origin(), "b.txt"), "bee theirs\n");
}
