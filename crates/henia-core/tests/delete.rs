//! Deleting and archiving sessions: an idle one, a running one, a parent with its children,
//! one whose copy holds work not merged, undo within the window, archive and restore, and
//! the refusal of a network client. Copies need git on the PATH.

use std::fs;
use std::path::Path;
use std::process::Command as Process;
use std::sync::Arc;
use std::time::Duration;

use henia_core::data::DataDir;
use henia_core::network::network_may;
use henia_core::App;
use henia_protocol::{
    Command, DeletePreview, Event, NewSchedule, PermissionMode, ProviderInput, ProviderKind,
    ResponseData, RunTarget, ScheduleKind, SessionInfo, SessionState, TaskMode,
};
use henia_provider::mock::{MockServer, Reply};
use serde_json::json;
use tempfile::TempDir;
use tokio::sync::broadcast::Receiver;

struct Bench {
    app: Arc<App>,
    events: Receiver<(String, Event)>,
    mock: MockServer,
    project: TempDir,
    data: TempDir,
}

async fn ok(app: &App, command: Command) -> ResponseData {
    app.handle(command).await.expect("command failed")
}

fn target() -> RunTarget {
    RunTarget::Henia {
        provider_id: "p".into(),
        model: "m".into(),
    }
}

fn git(dir: &Path, args: &[&str]) {
    let out = Process::new("git")
        .current_dir(dir)
        .args(args)
        .output()
        .expect("git runs");
    assert!(out.status.success(), "git {args:?}");
}

impl Bench {
    async fn new() -> Self {
        let mock = MockServer::start(Vec::new()).await;
        mock.set_models(json!({ "data": [{ "id": "m" }] }));
        let data = tempfile::tempdir().unwrap();
        let project = tempfile::tempdir().unwrap();
        fs::write(project.path().join("a.txt"), "one\n").unwrap();
        git(project.path(), &["init", "-q", "-b", "main"]);
        git(project.path(), &["config", "user.name", "Test"]);
        git(
            project.path(),
            &["config", "user.email", "test@example.test"],
        );
        git(project.path(), &["config", "core.autocrlf", "false"]);
        git(project.path(), &["add", "-A"]);
        git(project.path(), &["commit", "-q", "-m", "start"]);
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
        Self {
            app,
            events,
            mock,
            project,
            data,
        }
    }

    async fn session(&self, parent: Option<&str>) -> String {
        let create = Command::CreateSession {
            group_id: None,
            project_path: self.project.path().to_string_lossy().into_owned(),
            agent_id: None,
            parent_id: parent.map(String::from),
            target: Some(target()),
        };
        let ResponseData::Session { session } = ok(&self.app, create).await else {
            panic!("expected a session")
        };
        ok(
            &self.app,
            Command::SetPermissionMode {
                session_id: session.info.id.clone(),
                mode: PermissionMode::FullAccess,
            },
        )
        .await;
        session.info.id
    }

    async fn send(&self, id: &str, text: &str) {
        ok(
            &self.app,
            Command::SendMessage {
                session_id: id.into(),
                text: text.into(),
                delivery: None,
            },
        )
        .await;
    }

    async fn until(&mut self, wanted: impl Fn(&str, &Event) -> bool) {
        loop {
            let (id, event) = tokio::time::timeout(Duration::from_secs(30), self.events.recv())
                .await
                .expect("timed out waiting for an event")
                .expect("event channel closed");
            if wanted(&id, &event) {
                return;
            }
        }
    }

    async fn listed(&self) -> Vec<SessionInfo> {
        match ok(&self.app, Command::ListSessions).await {
            ResponseData::Sessions { sessions } => sessions,
            _ => unreachable!(),
        }
    }

    async fn preview(&self, id: &str) -> DeletePreview {
        let command = Command::PreviewDeleteSession {
            session_id: id.into(),
        };
        match ok(&self.app, command).await {
            ResponseData::DeletePreview { preview } => preview,
            _ => unreachable!(),
        }
    }

    async fn delete(&self, id: &str, force: bool) -> Result<u64, String> {
        let command = Command::DeleteSession {
            session_id: id.into(),
            force,
        };
        match self.app.handle(command).await? {
            ResponseData::SessionDeleted { undo_until } => Ok(undo_until),
            _ => unreachable!(),
        }
    }

    async fn exists(&self, id: &str) -> bool {
        let command = Command::GetSession {
            session_id: id.into(),
        };
        self.app.handle(command).await.is_ok()
    }

    /// Ends the undo window and waits until the session is purged.
    async fn purged(&self, id: &str) {
        self.purged_family(&[id]).await;
    }

    async fn purged_family(&self, ids: &[&str]) {
        self.app.clock().advance(Duration::from_secs(10));
        for _ in 0..200 {
            let mut remains = false;
            for id in ids {
                remains |= self.exists(id).await;
            }
            if !remains {
                return;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        panic!("the session was not purged");
    }

    fn db(&self) -> rusqlite::Connection {
        rusqlite::Connection::open(self.data.path().join("henia.db")).unwrap()
    }

    fn count(&self, sql: &str, id: &str) -> i64 {
        self.db()
            .query_row(sql, [id], |r| r.get(0))
            .expect("count runs")
    }

    async fn total_tokens(&self) -> u64 {
        let command = Command::GetUsage { session_id: None };
        match ok(&self.app, command).await {
            ResponseData::Usage { report } => report.total.input_tokens,
            _ => unreachable!(),
        }
    }
}

#[tokio::test]
async fn an_idle_session_goes_with_its_messages_and_keeps_the_totals() {
    let mut b = Bench::new().await;
    let id = b.session(None).await;
    b.mock.push(Reply::text("Hello there."));
    b.send(&id, "find the word zebra").await;
    b.until(|s, e| s == id && matches!(e, Event::TurnFinished { .. }))
        .await;
    let tokens = b.total_tokens().await;
    assert!(tokens > 0);
    assert!(b.count("SELECT COUNT(*) FROM messages WHERE session_id = ?1", &id) > 0);

    let preview = b.preview(&id).await;
    assert_eq!((preview.subsessions, preview.running), (0, false));
    assert!(preview.unmerged.is_empty() && preview.blocked.is_none());

    let undo_until = b.delete(&id, false).await.unwrap();
    assert!(undo_until > b.app.clock().now_ms());
    assert!(
        b.listed().await.iter().all(|s| s.id != id),
        "hidden at once"
    );
    // It cannot be started while it waits to be purged.
    let send = Command::SendMessage {
        session_id: id.clone(),
        text: "again".into(),
        delivery: None,
    };
    assert!(b.app.handle(send).await.is_err());

    b.purged(&id).await;
    for table in ["messages", "events"] {
        let sql = format!("SELECT COUNT(*) FROM {table} WHERE session_id = ?1");
        assert_eq!(b.count(&sql, &id), 0, "{table}");
    }
    assert_eq!(
        b.count("SELECT COUNT(*) FROM search WHERE session_id = ?1", &id),
        0
    );
    assert_eq!(b.total_tokens().await, tokens, "usage stays in the totals");
    assert_eq!(
        b.count(
            "SELECT COUNT(*) FROM usage WHERE body LIKE '%' || ?1 || '%'",
            &id
        ),
        0,
        "usage no longer names the session"
    );
    assert!(b
        .app
        .handle(Command::UndoDeleteSession { session_id: id })
        .await
        .is_err());
}

#[tokio::test]
async fn a_running_session_stops_when_deleted() {
    let mut b = Bench::new().await;
    let id = b.session(None).await;
    let Reply::Sse { lines, .. } = Reply::text("Slow answer.") else {
        unreachable!()
    };
    b.mock.push(Reply::Sse {
        lines,
        delay: Duration::from_secs(3),
        cut: false,
    });
    b.send(&id, "take your time").await;
    b.until(|s, e| s == id && matches!(e, Event::SessionUpdated { session } if session.state == SessionState::Running))
        .await;
    assert!(b.preview(&id).await.running);
    b.delete(&id, false).await.unwrap();
    b.until(|s, e| s == id && matches!(e, Event::TurnFinished { .. }))
        .await;
    b.purged(&id).await;
    // A late write from the stopped turn does not bring it back.
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(
        b.count("SELECT COUNT(*) FROM sessions WHERE id = ?1", &id),
        0
    );
}

#[tokio::test]
async fn a_parent_takes_its_children_and_its_tasks() {
    let b = Bench::new().await;
    let parent = b.session(None).await;
    let child = b.session(Some(&parent)).await;
    let grandchild = b.session(Some(&child)).await;
    let other = b.session(None).await;
    let task = |session: &str, mode| NewSchedule {
        session_id: session.into(),
        prompt: "check".into(),
        kind: Some(ScheduleKind::Every { minutes: 60 }),
        mode: Some(mode),
        ..serde_json::from_value(json!({ "session_id": "", "prompt": "" })).unwrap()
    };
    ok(
        &b.app,
        Command::CreateSchedule {
            schedule: task(&child, TaskMode::Continue),
        },
    )
    .await;
    ok(
        &b.app,
        Command::CreateSchedule {
            schedule: task(&parent, TaskMode::NewSession),
        },
    )
    .await;

    let preview = b.preview(&parent).await;
    assert_eq!((preview.subsessions, preview.tasks), (2, 1));
    b.delete(&parent, false).await.unwrap();
    let listed = b.listed().await;
    assert!(listed
        .iter()
        .all(|s| ![&parent, &child, &grandchild].contains(&&s.id)));
    assert!(listed.iter().any(|s| s.id == other));
    b.purged_family(&[&parent, &child, &grandchild]).await;
    assert!(!b.exists(&child).await && !b.exists(&grandchild).await);
    assert!(b.exists(&other).await);
    let ResponseData::Schedules { schedules } =
        ok(&b.app, Command::ListSchedules { session_id: None }).await
    else {
        unreachable!()
    };
    assert_eq!(schedules.len(), 1, "the task in the child went with it");
    assert_eq!(schedules[0].mode, TaskMode::NewSession);
    assert!(
        schedules[0].session_id.is_empty(),
        "only the link is cleared"
    );
}

#[tokio::test]
async fn a_copy_with_work_not_merged_needs_a_confirmed_delete() {
    let b = Bench::new().await;
    let parent = b.session(None).await;
    let command = Command::CreateIsolatedSubsession {
        parent_id: parent.clone(),
        target: Some(target()),
        carry_changes: false,
    };
    let ResponseData::Session { session } = ok(&b.app, command).await else {
        panic!("expected a session")
    };
    let copy = std::path::PathBuf::from(&session.info.project_path);
    fs::write(copy.join("a.txt"), "changed\n").unwrap();

    let preview = b.preview(&parent).await;
    assert_eq!(preview.unmerged.len(), 1);
    assert_eq!(preview.unmerged[0].changed_files, 1);
    let refused = b.delete(&parent, false).await.unwrap_err();
    assert!(refused.contains("not merged"), "{refused}");
    assert!(
        b.listed().await.iter().any(|s| s.id == parent),
        "still there"
    );

    b.delete(&parent, true).await.unwrap();
    b.purged(&parent).await;
    assert!(!copy.exists(), "the copy is deleted with it");
    let ResponseData::Workspaces { workspaces } =
        ok(&b.app, Command::ListWorkspaces { session_id: None }).await
    else {
        unreachable!()
    };
    assert!(workspaces.is_empty());
}

#[tokio::test]
async fn undo_within_the_window_brings_it_back() {
    let b = Bench::new().await;
    let parent = b.session(None).await;
    let child = b.session(Some(&parent)).await;
    b.delete(&parent, false).await.unwrap();
    ok(
        &b.app,
        Command::UndoDeleteSession {
            session_id: parent.clone(),
        },
    )
    .await;
    let listed = b.listed().await;
    assert!(listed.iter().any(|s| s.id == parent));
    assert!(listed.iter().any(|s| s.id == child));
    // The window ends: nothing is purged.
    b.app.clock().advance(Duration::from_secs(10));
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(b.exists(&parent).await && b.exists(&child).await);
    // Deleted again later, the first window does not cut the second one short.
    b.delete(&parent, false).await.unwrap();
    assert!(b.exists(&parent).await);
    b.purged(&parent).await;
}

#[tokio::test]
async fn a_session_marked_deleted_at_a_restart_is_purged() {
    let b = Bench::new().await;
    let id = b.session(None).await;
    b.delete(&id, false).await.unwrap();
    let Bench { app, data, .. } = b;
    drop(app);
    let app = App::open(&DataDir {
        path: data.path().to_path_buf(),
        portable: true,
    })
    .unwrap();
    let command = Command::GetSession { session_id: id };
    assert!(app.handle(command).await.is_err());
}

#[tokio::test]
async fn archive_hides_and_restore_brings_back_the_family() {
    let b = Bench::new().await;
    let parent = b.session(None).await;
    let child = b.session(Some(&parent)).await;
    let before = b.listed().await;
    let updated =
        |id: &str, list: &[SessionInfo]| list.iter().find(|s| s.id == id).unwrap().updated_at;
    ok(
        &b.app,
        Command::ArchiveSession {
            session_id: parent.clone(),
        },
    )
    .await;
    let listed = b.listed().await;
    for id in [&parent, &child] {
        let info = listed.iter().find(|s| &s.id == id).unwrap();
        assert!(info.archived_at.is_some(), "kept, marked archived");
        assert_eq!(info.updated_at, updated(id, &before), "keeps its time");
    }
    // Restoring the child brings back the parent it is listed under.
    ok(
        &b.app,
        Command::UnarchiveSession {
            session_id: child.clone(),
        },
    )
    .await;
    let listed = b.listed().await;
    assert!(listed.iter().all(|s| s.archived_at.is_none()));
}

#[tokio::test]
async fn a_task_waits_while_its_session_is_archived() {
    let b = Bench::new().await;
    let id = b.session(None).await;
    b.mock.push(Reply::text("Checked."));
    let schedule = NewSchedule {
        session_id: id.clone(),
        prompt: "check the build".into(),
        kind: Some(ScheduleKind::Every { minutes: 60 }),
        mode: Some(TaskMode::Continue),
        ..serde_json::from_value(json!({ "session_id": "", "prompt": "" })).unwrap()
    };
    ok(&b.app, Command::CreateSchedule { schedule }).await;
    let archive = Command::ArchiveSession {
        session_id: id.clone(),
    };
    ok(&b.app, archive).await;
    let runs = || async {
        match ok(&b.app, Command::ListSchedules { session_id: None }).await {
            ResponseData::Schedules { schedules } => schedules[0].runs,
            _ => unreachable!(),
        }
    };
    b.app.clock().advance(Duration::from_secs(2 * 3600));
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert_eq!(runs().await, 0, "no run while archived");

    let restore = Command::UnarchiveSession {
        session_id: id.clone(),
    };
    ok(&b.app, restore).await;
    for _ in 0..200 {
        if runs().await == 1 {
            return;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("the task did not run after the restore");
}

#[test]
fn a_network_client_may_archive_but_not_delete() {
    let id = || "s".to_string();
    assert!(network_may(&Command::ArchiveSession { session_id: id() }));
    assert!(network_may(&Command::UnarchiveSession { session_id: id() }));
    assert!(!network_may(&Command::DeleteSession {
        session_id: id(),
        force: false,
    }));
    assert!(!network_may(&Command::UndoDeleteSession {
        session_id: id()
    }));
    assert!(!network_may(&Command::PreviewDeleteSession {
        session_id: id()
    }));
}
