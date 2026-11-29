//! Project groups in the sidebar: a session tree moves as one, deleting a group keeps its
//! sessions, and a child is always in its parent's group.

use std::sync::Arc;

use henia_core::data::DataDir;
use henia_core::App;
use henia_protocol::{
    Command, ProjectGroup, ProviderInput, ProviderKind, ResponseData, SessionInfo,
};
use henia_provider::mock::MockServer;
use serde_json::json;
use tempfile::TempDir;

struct Harness {
    app: Arc<App>,
    project: TempDir,
    _data: TempDir,
    _mock: MockServer,
}

impl Harness {
    async fn new() -> Self {
        let mock = MockServer::start(Vec::new()).await;
        mock.set_models(json!({ "data": [{ "id": "mock-model" }] }));
        let data = tempfile::tempdir().unwrap();
        let app = App::open(&DataDir {
            path: data.path().to_path_buf(),
            portable: true,
        })
        .unwrap();
        let provider = ProviderInput {
            id: None,
            name: "Mock".into(),
            kind: ProviderKind::Venice,
            base_url: mock.url.clone(),
            api_key: Some("sk-test".into()),
            role: Default::default(),
        };
        app.handle(Command::SaveProvider { provider })
            .await
            .unwrap();
        Self {
            app,
            project: tempfile::tempdir().unwrap(),
            _data: data,
            _mock: mock,
        }
    }

    async fn ok(&self, command: Command) -> ResponseData {
        self.app.handle(command).await.expect("command failed")
    }

    async fn session(&self, parent: Option<&str>, group: Option<&str>) -> SessionInfo {
        let ResponseData::Session { session } = self
            .ok(Command::CreateSession {
                project_path: self.project.path().to_string_lossy().into_owned(),
                agent_id: None,
                parent_id: parent.map(str::to_string),
                target: None,
                group_id: group.map(str::to_string),
            })
            .await
        else {
            panic!("expected a session")
        };
        if parent.is_none() {
            let ResponseData::Providers { providers } = self.ok(Command::ListProviders).await
            else {
                panic!("expected providers")
            };
            self.ok(Command::SetModel {
                session_id: session.info.id.clone(),
                provider_id: providers[0].id.clone(),
                model: "mock-model".into(),
            })
            .await;
        }
        self.info(&session.info.id).await
    }

    async fn info(&self, id: &str) -> SessionInfo {
        let ResponseData::Sessions { sessions } = self.ok(Command::ListSessions).await else {
            panic!("expected sessions")
        };
        sessions
            .into_iter()
            .find(|s| s.id == id)
            .expect("no such session")
    }

    async fn groups(&self, command: Command) -> Vec<ProjectGroup> {
        let ResponseData::ProjectGroups { groups } = self.ok(command).await else {
            panic!("expected groups")
        };
        groups
    }

    async fn group(&self, name: &str) -> String {
        let groups = self
            .groups(Command::CreateProjectGroup { name: name.into() })
            .await;
        groups.into_iter().find(|g| g.name == name).unwrap().id
    }
}

#[tokio::test]
async fn a_session_moves_with_its_children_and_keeps_its_time() {
    let h = Harness::new().await;
    let work = h.group("Work").await;
    let parent = h.session(None, None).await;
    let child = h.session(Some(&parent.id), None).await;
    let grandchild = h.session(Some(&child.id), None).await;
    let other = h.session(None, None).await;
    let before = h.info(&parent.id).await.updated_at;

    // Moving a child moves the whole tree of its root.
    h.groups(Command::MoveSessionToGroup {
        session_id: grandchild.id.clone(),
        group_id: Some(work.clone()),
    })
    .await;
    for id in [&parent.id, &child.id, &grandchild.id] {
        assert_eq!(h.info(id).await.group_id.as_deref(), Some(work.as_str()));
    }
    assert_eq!(h.info(&other.id).await.group_id, None);
    assert_eq!(h.info(&parent.id).await.updated_at, before);

    // A child started later joins its parent's group, whatever it asked for.
    let free = h.group("Freelance").await;
    let late = h.session(Some(&parent.id), Some(&free)).await;
    assert_eq!(late.group_id.as_deref(), Some(work.as_str()));

    h.groups(Command::MoveSessionToGroup {
        session_id: parent.id.clone(),
        group_id: None,
    })
    .await;
    for id in [&parent.id, &child.id, &grandchild.id, &late.id] {
        assert_eq!(h.info(id).await.group_id, None);
    }
}

#[tokio::test]
async fn deleting_a_group_keeps_its_sessions() {
    let h = Harness::new().await;
    let work = h.group("Work").await;
    let started = h.session(None, Some(&work)).await;
    assert_eq!(started.group_id.as_deref(), Some(work.as_str()));
    // An unknown group is not kept: the session starts ungrouped.
    assert_eq!(h.session(None, Some("gone")).await.group_id, None);

    let groups = h
        .groups(Command::DeleteProjectGroup {
            group_id: work.clone(),
        })
        .await;
    assert!(groups.is_empty());
    assert_eq!(h.info(&started.id).await.group_id, None);
    assert!(h
        .app
        .handle(Command::MoveSessionToGroup {
            session_id: started.id.clone(),
            group_id: Some(work),
        })
        .await
        .is_err());
}

#[tokio::test]
async fn groups_are_renamed_folded_and_reordered() {
    let h = Harness::new().await;
    let work = h.group("Work").await;
    let free = h.group("Freelance").await;
    let groups = h
        .groups(Command::ReorderProjectGroups {
            group_ids: vec![free.clone(), work.clone()],
        })
        .await;
    assert_eq!(
        groups.iter().map(|g| g.name.as_str()).collect::<Vec<_>>(),
        ["Freelance", "Work"]
    );
    h.groups(Command::RenameProjectGroup {
        group_id: work.clone(),
        name: "  Day   job ".into(),
    })
    .await;
    let groups = h
        .groups(Command::SetProjectGroupCollapsed {
            group_id: work.clone(),
            collapsed: true,
        })
        .await;
    let day = groups.iter().find(|g| g.id == work).unwrap();
    assert_eq!((day.name.as_str(), day.collapsed), ("Day job", true));
    assert!(h
        .app
        .handle(Command::CreateProjectGroup { name: " ".into() })
        .await
        .is_err());
    assert_eq!(h.groups(Command::ListProjectGroups).await.len(), 2);
}
