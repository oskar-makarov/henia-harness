//! Provider presets and the per-provider model catalog with the user's choice.

use std::collections::HashMap;

use henia_protocol::{CatalogModel, ModelCatalog, ModelInfo, ProviderKind, ProviderPreset};
use henia_provider::{Provider, VENICE_BASE_URL};

pub fn presets() -> Vec<ProviderPreset> {
    let preset = |kind, name: &str, base_url: &str, key_url: Option<&str>, note: Option<&str>| {
        ProviderPreset {
            kind,
            name: name.into(),
            base_url: base_url.into(),
            needs_api_key: kind != ProviderKind::OpenaiCompatible,
            key_url: key_url.map(str::to_string),
            extra_body: Provider::extra_body(kind).map(|extra| extra.to_string()),
            note: note.map(str::to_string),
        }
    };
    vec![
        preset(
            ProviderKind::Venice,
            "Venice",
            VENICE_BASE_URL,
            Some("https://venice.ai/settings/api"),
            Some("Henia turns off the system prompt Venice would otherwise add."),
        ),
        preset(
            ProviderKind::Openrouter,
            "OpenRouter",
            "https://openrouter.ai/api/v1",
            Some("https://openrouter.ai/settings/keys"),
            None,
        ),
        preset(
            ProviderKind::Openai,
            "OpenAI",
            "https://api.openai.com/v1",
            Some("https://platform.openai.com/api-keys"),
            Some(
                "Uses the Responses API. The model list carries no capabilities, so every model \
                 is enabled at first.",
            ),
        ),
        preset(
            ProviderKind::Anthropic,
            "Anthropic",
            "https://api.anthropic.com/v1",
            Some("https://platform.claude.com/settings/keys"),
            Some(
                "Uses the Messages API, with prompt caching and summaries of the model's \
                 thinking.",
            ),
        ),
        preset(
            ProviderKind::OpenaiCompatible,
            "OpenAI-compatible server",
            "",
            None,
            Some("Any server with /chat/completions and /models, local ones included."),
        ),
    ]
}

/// Merges a freshly loaded list into the stored catalog. The user's choice survives;
/// on the first load models that support tools are enabled (all of them when the
/// provider does not say). Models missing from the new list are kept once, marked removed.
pub fn merge(old: &ModelCatalog, loaded: Vec<ModelInfo>, now: u64) -> ModelCatalog {
    let first_load = old.fetched_at.is_none();
    let previous: HashMap<&str, &CatalogModel> =
        old.models.iter().map(|m| (m.info.id.as_str(), m)).collect();
    let reports_tools = loaded.iter().any(|m| m.supports_tools.is_some());
    let default_enabled = |info: &ModelInfo| !reports_tools || info.supports_tools == Some(true);

    let mut models: Vec<CatalogModel> = loaded
        .iter()
        .map(|info| match previous.get(info.id.as_str()) {
            Some(known) => CatalogModel {
                info: info.clone(),
                enabled: known.enabled,
                is_new: false,
                removed: false,
            },
            None => CatalogModel {
                info: info.clone(),
                enabled: default_enabled(info),
                is_new: !first_load,
                removed: false,
            },
        })
        .collect();
    let still_there: Vec<&str> = loaded.iter().map(|m| m.id.as_str()).collect();
    models.extend(
        old.models
            .iter()
            .filter(|m| !m.removed && !still_there.contains(&m.info.id.as_str()))
            .map(|m| CatalogModel {
                removed: true,
                is_new: false,
                ..m.clone()
            }),
    );
    ModelCatalog {
        provider_id: old.provider_id.clone(),
        models,
        fetched_at: Some(now),
    }
}

/// `None` changes every model.
pub fn set_enabled(catalog: &mut ModelCatalog, models: Option<&[String]>, enabled: bool) {
    for model in &mut catalog.models {
        if models.is_none_or(|ids| ids.contains(&model.info.id)) {
            model.enabled = enabled;
        }
    }
}

/// Models a session can use.
pub fn enabled(catalog: &ModelCatalog) -> Vec<ModelInfo> {
    catalog
        .models
        .iter()
        .filter(|m| m.enabled && !m.removed)
        .map(|m| m.info.clone())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn model(id: &str, tools: Option<bool>) -> ModelInfo {
        ModelInfo {
            id: id.into(),
            supports_tools: tools,
            ..Default::default()
        }
    }

    fn state(catalog: &ModelCatalog) -> Vec<(String, bool, bool, bool)> {
        catalog
            .models
            .iter()
            .map(|m| (m.info.id.clone(), m.enabled, m.is_new, m.removed))
            .collect()
    }

    fn row(id: &str, enabled: bool, is_new: bool, removed: bool) -> (String, bool, bool, bool) {
        (id.into(), enabled, is_new, removed)
    }

    #[test]
    fn first_load_enables_tool_models() {
        let empty = ModelCatalog {
            provider_id: "p".into(),
            ..Default::default()
        };
        let catalog = merge(
            &empty,
            vec![model("a", Some(true)), model("b", Some(false))],
            1,
        );
        assert_eq!(
            state(&catalog),
            [row("a", true, false, false), row("b", false, false, false)]
        );
        assert_eq!(catalog.fetched_at, Some(1));

        // Without capability data everything starts enabled.
        let catalog = merge(&empty, vec![model("a", None), model("b", None)], 1);
        assert_eq!(
            state(&catalog),
            [row("a", true, false, false), row("b", true, false, false)]
        );
    }

    #[test]
    fn reload_keeps_choice_and_marks_changes() {
        let empty = ModelCatalog::default();
        let mut catalog = merge(
            &empty,
            vec![model("a", Some(true)), model("b", Some(true))],
            1,
        );
        set_enabled(&mut catalog, Some(&["a".to_string()]), false);

        let catalog = merge(
            &catalog,
            vec![model("b", Some(true)), model("c", Some(true))],
            2,
        );
        assert_eq!(
            state(&catalog),
            [
                row("b", true, false, false),
                row("c", true, true, false),
                row("a", false, false, true)
            ]
        );
        assert_eq!(enabled(&catalog).len(), 2, "removed models are not offered");

        // A removed model is listed once, then dropped. A returning model is new again.
        let catalog = merge(
            &catalog,
            vec![model("b", Some(true)), model("c", Some(true))],
            3,
        );
        assert_eq!(
            state(&catalog),
            [row("b", true, false, false), row("c", true, false, false)]
        );
    }

    #[test]
    fn enable_and_disable_all() {
        let mut catalog = merge(
            &ModelCatalog::default(),
            vec![model("a", None), model("b", None)],
            1,
        );
        set_enabled(&mut catalog, None, false);
        assert!(enabled(&catalog).is_empty());
        set_enabled(&mut catalog, None, true);
        assert_eq!(enabled(&catalog).len(), 2);
    }

    #[test]
    fn presets_follow_the_docs() {
        let presets = presets();
        let url = |kind| {
            presets
                .iter()
                .find(|p| p.kind == kind)
                .unwrap()
                .base_url
                .clone()
        };
        assert_eq!(url(ProviderKind::Venice), "https://api.venice.ai/api/v1");
        assert_eq!(
            url(ProviderKind::Openrouter),
            "https://openrouter.ai/api/v1"
        );
        assert_eq!(url(ProviderKind::Openai), "https://api.openai.com/v1");
        assert_eq!(url(ProviderKind::Anthropic), "https://api.anthropic.com/v1");
        // Only Venice gets extra request fields.
        let extras: Vec<ProviderKind> = presets
            .iter()
            .filter(|p| p.extra_body.is_some())
            .map(|p| p.kind)
            .collect();
        assert_eq!(extras, [ProviderKind::Venice]);
    }
}
