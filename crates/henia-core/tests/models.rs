//! Model catalog and agent registry commands against a scripted provider.

use henia_core::data::DataDir;
use henia_core::App;
use henia_protocol::{
    Command, ModelCatalog, ProviderInput, ProviderKind, ProviderRole, ResponseData,
};
use henia_provider::mock::MockServer;
use serde_json::json;

async fn catalog(app: &App, command: Command) -> ModelCatalog {
    match app.handle(command).await.unwrap() {
        ResponseData::ModelCatalog { catalog } => catalog,
        other => panic!("unexpected response {other:?}"),
    }
}

fn state(catalog: &ModelCatalog) -> Vec<(&str, bool, bool, bool)> {
    catalog
        .models
        .iter()
        .map(|m| (m.info.id.as_str(), m.enabled, m.is_new, m.removed))
        .collect()
}

#[tokio::test]
async fn catalog_keeps_the_choice_across_loads() {
    let mock = MockServer::start(vec![]).await;
    let model = |id: &str, tools: bool| json!({ "id": id, "model_spec": { "capabilities": { "supportsFunctionCalling": tools } } });
    mock.set_models(json!({ "data": [model("a", true), model("b", false), model("c", true)] }));
    let data = tempfile::tempdir().unwrap();
    let app = App::open(&DataDir {
        path: data.path().to_path_buf(),
        portable: true,
    })
    .unwrap();
    let provider = ProviderInput {
        id: Some("p".into()),
        name: "Mock".into(),
        kind: ProviderKind::Venice,
        base_url: mock.url.clone(),
        api_key: Some("k".into()),
        role: ProviderRole::Chat,
    };
    app.handle(Command::SaveProvider { provider })
        .await
        .unwrap();

    let empty = catalog(
        &app,
        Command::GetModelCatalog {
            provider_id: "p".into(),
        },
    )
    .await;
    assert_eq!(empty.fetched_at, None);

    // The first list loads by itself and enables the models with tools.
    let ResponseData::Models { models } = app
        .handle(Command::ListModels {
            provider_id: "p".into(),
        })
        .await
        .unwrap()
    else {
        panic!("expected models")
    };
    let ids: Vec<&str> = models.iter().map(|m| m.id.as_str()).collect();
    assert_eq!(ids, ["a", "c"]);

    let changed = Command::SetModelsEnabled {
        provider_id: "p".into(),
        models: Some(vec!["a".into(), "b".into()]),
        enabled: true,
    };
    catalog(&app, changed).await;
    let off = Command::SetModelsEnabled {
        provider_id: "p".into(),
        models: Some(vec!["c".into()]),
        enabled: false,
    };
    catalog(&app, off).await;

    mock.set_models(json!({ "data": [model("a", true), model("b", false), model("d", true)] }));
    let reloaded = catalog(
        &app,
        Command::RefreshModels {
            provider_id: "p".into(),
        },
    )
    .await;
    assert_eq!(
        state(&reloaded),
        [
            ("a", true, false, false),
            ("b", true, false, false),
            ("d", true, true, false),
            ("c", false, false, true)
        ]
    );

    let none = Command::SetModelsEnabled {
        provider_id: "p".into(),
        models: None,
        enabled: false,
    };
    assert!(catalog(&app, none).await.models.iter().all(|m| !m.enabled));
    let ResponseData::Models { models } = app
        .handle(Command::ListModels {
            provider_id: "p".into(),
        })
        .await
        .unwrap()
    else {
        panic!("expected models")
    };
    assert!(models.is_empty());

    // The choice survives a restart.
    drop(app);
    let app = App::open(&DataDir {
        path: data.path().to_path_buf(),
        portable: true,
    })
    .unwrap();
    let stored = catalog(
        &app,
        Command::GetModelCatalog {
            provider_id: "p".into(),
        },
    )
    .await;
    assert_eq!(stored.models.len(), 4);
    assert!(stored.models.iter().all(|m| !m.enabled));

    let ResponseData::ProviderPresets { presets } =
        app.handle(Command::ListProviderPresets).await.unwrap()
    else {
        panic!("expected presets")
    };
    assert_eq!(presets.len(), 5);
}

#[tokio::test]
async fn registry_is_downloaded_only_on_request_and_cached() {
    let mock = MockServer::start(vec![]).await;
    mock.set_models(json!({ "version": "1.0.0", "agents": [{
        "id": "gemini", "name": "Gemini CLI", "version": "0.68.0", "description": "Google's CLI",
        "distribution": { "npx": { "package": "@google/gemini-cli@0.68.0", "args": ["--acp"] } }
    }] }));
    // Only this test in this binary reads the variable.
    std::env::set_var("HENIA_ACP_REGISTRY_URL", format!("{}/models", mock.url));
    let data = tempfile::tempdir().unwrap();
    let app = App::open(&DataDir {
        path: data.path().to_path_buf(),
        portable: true,
    })
    .unwrap();

    let cached = match app
        .handle(Command::GetAgentRegistry { refresh: false })
        .await
        .unwrap()
    {
        ResponseData::AgentRegistry { registry } => registry,
        other => panic!("unexpected response {other:?}"),
    };
    assert!(
        cached.agents.is_empty() && cached.fetched_at.is_none(),
        "no download without asking"
    );

    let fresh = match app
        .handle(Command::GetAgentRegistry { refresh: true })
        .await
        .unwrap()
    {
        ResponseData::AgentRegistry { registry } => registry,
        other => panic!("unexpected response {other:?}"),
    };
    assert_eq!(fresh.agents.len(), 1);
    let gemini = &fresh.agents[0];
    assert_eq!(gemini.distribution, ["npx"]);
    assert!(!gemini.installed);
    let install = gemini.install_command.as_deref().unwrap();
    assert!(
        install.starts_with("npm install --prefix ")
            && install.ends_with("@google/gemini-cli@0.68.0"),
        "{install}"
    );

    mock.set_models(json!({ "agents": [] }));
    let cached = match app
        .handle(Command::GetAgentRegistry { refresh: false })
        .await
        .unwrap()
    {
        ResponseData::AgentRegistry { registry } => registry,
        other => panic!("unexpected response {other:?}"),
    };
    assert_eq!(cached.agents.len(), 1, "the cached copy is served");
}
