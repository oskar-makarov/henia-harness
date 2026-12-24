//! `HENIA_ACP_V2=1`: agents are asked for the newest version of the protocol first. A test
//! file of its own, since the variable is read by the whole process.

use std::fs;
use std::time::Duration;

use henia_core::data::DataDir;
use henia_core::App;
use henia_protocol::{Command, CustomAgent, Event, ResponseData, TurnEnd};
use serde_json::Value;

#[tokio::test]
async fn the_agent_picks_the_version_when_the_user_wants_the_newest() {
    std::env::set_var("HENIA_ACP_V2", "1");
    for (speaks, used) in [("--both", 2), ("--v1", 1)] {
        let data = tempfile::tempdir().unwrap();
        let project = tempfile::tempdir().unwrap();
        let record = project.path().join("rpc.jsonl");
        let app = App::open(&DataDir {
            path: data.path().to_path_buf(),
            portable: true,
        })
        .unwrap();
        let mut events = app.subscribe();
        let agent = CustomAgent {
            id: "mock".into(),
            name: "Mock agent".into(),
            command: env!("CARGO_BIN_EXE_mock_acp").into(),
            args: [speaks, "--record-rpc", &record.display().to_string()]
                .map(str::to_string)
                .to_vec(),
        };
        app.handle(Command::SaveCustomAgent { agent })
            .await
            .unwrap();
        let create = Command::CreateSession {
            group_id: None,
            parent_id: None,
            target: None,
            project_path: project.path().display().to_string(),
            agent_id: Some("mock".into()),
        };
        let ResponseData::Session { session } = app.handle(create).await.unwrap() else {
            panic!("expected a session")
        };
        let send = Command::SendMessage {
            delivery: None,
            session_id: session.info.id.clone(),
            text: "hello".into(),
        };
        app.handle(send).await.unwrap();
        loop {
            let (_, event) = tokio::time::timeout(Duration::from_secs(30), events.recv())
                .await
                .expect("timed out")
                .unwrap();
            if let Event::TurnFinished { reason, .. } = event {
                assert_eq!(reason, TurnEnd::Finished);
                break;
            }
        }
        let calls: Vec<Value> = fs::read_to_string(&record)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(calls[0]["params"]["protocolVersion"], 2);
        // The fields of version 1 are there for an agent that knows no other.
        assert_eq!(calls[0]["params"]["clientCapabilities"]["terminal"], true);
        let new = calls.iter().find(|c| c["method"] == "session/new").unwrap();
        let typed = new["params"]["mcpServers"][0]["type"] == "stdio";
        assert_eq!(typed, used == 2, "{speaks} works with version {used}");
        app.close().await;
    }
}
