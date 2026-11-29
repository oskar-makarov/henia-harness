//! Skills seen by the model: an index in the system prompt, the full text on demand.

use std::fs;

use henia_core::data::DataDir;
use henia_core::App;
use henia_protocol::{
    Command, Event, ProviderInput, ProviderKind, ResponseData, RunTarget, SkillSource, ToolResult,
};
use henia_provider::mock::{MockServer, Reply};

async fn ok(app: &App, command: Command) -> ResponseData {
    app.handle(command).await.expect("command failed")
}

#[tokio::test]
async fn skill_index_in_the_prompt_and_full_text_on_demand() {
    let data = tempfile::tempdir().unwrap();
    // The user's own global rule files stay out of the prompt here.
    std::env::set_var("HENIA_IMPORT_HOME", data.path());
    let project = tempfile::tempdir().unwrap();
    let skill = data.path().join("skills").join("pdf");
    fs::create_dir_all(&skill).unwrap();
    fs::write(
        skill.join("SKILL.md"),
        "---\nname: pdf\ndescription: Work with PDF files\n---\nAlways use pdftotext first.",
    )
    .unwrap();
    let project_skill = project.path().join(".henia").join("skills").join("deploy");
    fs::create_dir_all(&project_skill).unwrap();
    fs::write(
        project_skill.join("SKILL.md"),
        "---\nname: deploy\ndescription: Ship the app\n---\nRun make deploy.",
    )
    .unwrap();

    let app = App::open(&DataDir {
        path: data.path().to_path_buf(),
        portable: true,
    })
    .unwrap();
    let mut events = app.subscribe();
    let mock = MockServer::start(vec![
        Reply::tool_calls(&[("s1", "load_skill", r#"{"name":"pdf"}"#)]),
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
    ok(&app, Command::SaveProvider { provider }).await;
    let project_path = project.path().to_string_lossy().into_owned();

    let ResponseData::Skills { skills } = ok(
        &app,
        Command::ListSkills {
            project_path: Some(project_path.clone()),
        },
    )
    .await
    else {
        panic!()
    };
    let skills: Vec<_> = skills
        .into_iter()
        .filter(|s| s.source != SkillSource::External)
        .collect();
    assert_eq!(skills.len(), 2);
    assert_eq!(
        (skills[0].name.as_str(), skills[0].source),
        ("deploy", SkillSource::Project)
    );
    assert_eq!(
        (skills[1].name.as_str(), skills[1].source),
        ("pdf", SkillSource::Henia)
    );

    let create = Command::CreateSession {
        group_id: None,
        project_path: project_path.clone(),
        agent_id: None,
        parent_id: None,
        target: Some(RunTarget::Henia {
            provider_id: "p".into(),
            model: "m".into(),
        }),
    };
    let ResponseData::Session { session } = ok(&app, create).await else {
        panic!()
    };
    let id = session.info.id;
    let ResponseData::SystemPrompt { prompt } = ok(
        &app,
        Command::GetSystemPrompt {
            session_id: id.clone(),
        },
    )
    .await
    else {
        panic!()
    };
    let ids: Vec<&str> = prompt.blocks.iter().map(|b| b.id.as_str()).collect();
    assert_eq!(ids, ["base", "skills", "environment"]);
    let index = &prompt.blocks[1].text;
    assert!(
        index.contains("- deploy: Ship the app") && index.contains("- pdf: Work with PDF files")
    );
    assert!(
        !prompt.text.contains("pdftotext"),
        "only the index is in the prompt"
    );

    ok(
        &app,
        Command::SendMessage {
            session_id: id.clone(),
            text: "Read the PDF".into(),
            delivery: None,
        },
    )
    .await;
    let mut loaded = None;
    loop {
        let (sid, event) = tokio::time::timeout(std::time::Duration::from_secs(30), events.recv())
            .await
            .unwrap()
            .unwrap();
        match event {
            Event::ToolCallFinished {
                result: ToolResult::Text { text },
                ..
            } => loaded = Some(text),
            Event::TurnFinished { .. } if sid == id => break,
            _ => {}
        }
    }
    assert!(loaded.unwrap().contains("Always use pdftotext first."));
    let first = &mock.requests()[0].body;
    // What the model got is exactly what the user is shown.
    assert_eq!(
        first["messages"][0]["content"].as_str().unwrap().as_bytes(),
        prompt.text.as_bytes()
    );
    assert!(first["tools"]
        .as_array()
        .unwrap()
        .iter()
        .any(|t| t["function"]["name"] == "load_skill"));

    ok(
        &app,
        Command::SetSkillEnabled {
            skill_id: "henia:pdf".into(),
            enabled: false,
        },
    )
    .await;
    let ResponseData::SystemPrompt { prompt } =
        ok(&app, Command::GetSystemPrompt { session_id: id }).await
    else {
        panic!()
    };
    assert!(prompt.text.contains("deploy") && !prompt.text.contains("- pdf:"));
}
