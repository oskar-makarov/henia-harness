//! Rules for children of a session: which engine and model a subsession or subagent runs
//! on, the subagent types, and the limits on how many and how deep.

use henia_protocol::{
    default_copy_skips, AgentType, DelegationMode, DelegationSettings, IsolationMode,
    PermissionMode, RunTarget,
};

use crate::store::Store;

const SETTINGS: &str = "delegation";
const AGENT_TYPES: &str = "agent_types";

/// Session-local overrides for the Codex ACP adapter. Do not edit the user's config.
pub(crate) fn codex_config(text: Option<&str>) -> Result<String, String> {
    let mut value: serde_json::Value = match text {
        Some(text) => {
            serde_json::from_str(text).map_err(|e| format!("Invalid CODEX_CONFIG: {e}"))?
        }
        None => serde_json::json!({}),
    };
    let object = value
        .as_object_mut()
        .ok_or("CODEX_CONFIG must be an object.")?;
    for key in ["agents", "features", "skills"] {
        let field = object.entry(key).or_insert_with(|| serde_json::json!({}));
        if !field.is_object() {
            return Err(format!("CODEX_CONFIG.{key} must be an object."));
        }
    }
    value["agents"]["enabled"] = false.into();
    value["features"]["multi_agent"] = false.into();
    value["features"]["multi_agent_v2"] = false.into();
    // Henia exposes the catalog through search and slash commands, not every prompt.
    value["skills"]["include_instructions"] = false.into();
    Ok(value.to_string())
}

pub fn default_settings() -> DelegationSettings {
    DelegationSettings {
        mode: DelegationMode::Subsession,
        subsession_target: RunTarget::Inherit,
        subagent_target: RunTarget::Inherit,
        max_concurrent: 10,
        max_depth: 2,
        isolation: IsolationMode::Shared,
        copy_skips: default_copy_skips(),
    }
}

fn key(project: Option<&str>) -> String {
    match project {
        Some(project) => format!("{SETTINGS}:{project}"),
        None => SETTINGS.into(),
    }
}

/// The project's own rules, else the global ones, else the defaults. The flag tells
/// whether the project has its own. An isolated copy has the rules of its project.
pub fn settings(
    store: &Store,
    project: Option<&str>,
) -> Result<(DelegationSettings, bool), String> {
    let origin = project.and_then(crate::workspace::origin_of);
    if let Some(project) = origin.as_deref().or(project) {
        if let Some(own) = store.json_setting(&key(Some(project)))? {
            return Ok((own, true));
        }
    }
    let global = store
        .json_setting(&key(None))?
        .unwrap_or_else(default_settings);
    Ok((global, false))
}

pub fn save_settings(
    store: &Store,
    project: Option<&str>,
    settings: &DelegationSettings,
) -> Result<(), String> {
    if settings.max_concurrent == 0 || settings.max_depth == 0 {
        return Err("The limits must be at least 1.".into());
    }
    if settings.max_concurrent > crate::pool::MAX_CONCURRENT_CAP {
        return Err(format!(
            "At most {} subagents can run at once.",
            crate::pool::MAX_CONCURRENT_CAP
        ));
    }
    store.set_json_setting(&key(project), settings)
}

fn builtin_types() -> Vec<AgentType> {
    vec![
        AgentType {
            name: "general".into(),
            description: "Works on a task with the same tools as its parent.".into(),
            instructions: String::new(),
            target: None,
            tools: None,
            read_only: false,
            builtin: true,
        },
        AgentType {
            name: "explorer".into(),
            description: "Reads and searches only: finds files, code and facts and reports them."
                .into(),
            instructions: "Only read and search. Do not change files or run commands. \
                           Report what you found, with file paths."
                .into(),
            target: None,
            tools: Some(vec![
                "read_file".into(),
                "list_dir".into(),
                "glob".into(),
                "grep".into(),
            ]),
            read_only: true,
            builtin: true,
        },
    ]
}

pub fn agent_types(store: &Store) -> Result<Vec<AgentType>, String> {
    let mut types = builtin_types();
    let custom: Vec<AgentType> = store.json_setting(AGENT_TYPES)?.unwrap_or_default();
    types.extend(custom);
    Ok(types)
}

pub fn save_agent_type(store: &Store, agent_type: AgentType) -> Result<(), String> {
    let name = agent_type.name.trim().to_string();
    if name.is_empty() {
        return Err("A subagent type needs a name.".into());
    }
    if name.starts_with("henia:") {
        return Err("Names that start with `henia:` are kept for Henia.".into());
    }
    if builtin_types().iter().any(|t| t.name == name) {
        return Err(format!(
            "`{name}` is a built-in type and cannot be replaced."
        ));
    }
    let mut custom: Vec<AgentType> = store.json_setting(AGENT_TYPES)?.unwrap_or_default();
    custom.retain(|t| t.name != name);
    custom.push(AgentType {
        name,
        builtin: false,
        ..agent_type
    });
    store.set_json_setting(AGENT_TYPES, &custom)
}

/// Reads `inherit`, `henia:<provider>:<model>` or `agent:<agent>[:<model>]`.
/// A model may itself contain colons; a provider or agent id does not.
pub fn parse_target(text: &str) -> Result<RunTarget, String> {
    let text = text.trim();
    if text == "inherit" {
        return Ok(RunTarget::Inherit);
    }
    let bad = || {
        format!("`{text}` is not a valid target. Use inherit, henia:<provider>:<model> or agent:<agent>[:<model>].")
    };
    let (kind, rest) = text.split_once(':').ok_or_else(bad)?;
    match kind {
        "henia" => {
            let (provider_id, model) = rest.split_once(':').ok_or_else(bad)?;
            if provider_id.is_empty() || model.is_empty() {
                return Err(bad());
            }
            Ok(RunTarget::Henia {
                provider_id: provider_id.into(),
                model: model.into(),
            })
        }
        "agent" => {
            let (agent_id, model) = match rest.split_once(':') {
                Some((agent, model)) => (agent, Some(model.to_string())),
                None => (rest, None),
            };
            if agent_id.is_empty() {
                return Err(bad());
            }
            Ok(RunTarget::Agent {
                agent_id: agent_id.into(),
                model: model.filter(|m| !m.is_empty()),
            })
        }
        _ => Err(bad()),
    }
}

pub fn target_text(target: &RunTarget) -> String {
    match target {
        RunTarget::Inherit => "inherit".into(),
        RunTarget::Henia { provider_id, model } => format!("henia:{provider_id}:{model}"),
        RunTarget::Agent {
            agent_id,
            model: Some(model),
        } => format!("agent:{agent_id}:{model}"),
        RunTarget::Agent {
            agent_id,
            model: None,
        } => format!("agent:{agent_id}"),
    }
}

/// The more careful of two modes: a child never gets more rights than its parent.
pub fn narrower(a: PermissionMode, b: PermissionMode) -> PermissionMode {
    let rank = |mode| match mode {
        PermissionMode::Plan => 0,
        PermissionMode::Ask => 1,
        PermissionMode::AcceptEdits => 2,
        PermissionMode::Auto => 3,
        PermissionMode::FullAccess => 4,
    };
    if rank(a) <= rank(b) {
        a
    } else {
        b
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codex_delegation_overrides_preserve_unrelated_settings() {
        let value: serde_json::Value = serde_json::from_str(&codex_config(Some(
            r#"{"model":"custom","features":{"other":true,"multi_agent_v2":true},"agents":{"max_depth":2}}"#,
        )).unwrap()).unwrap();
        assert_eq!(value["model"], "custom");
        assert_eq!(value["features"]["other"], true);
        assert_eq!(value["features"]["multi_agent_v2"], false);
        assert_eq!(value["agents"]["enabled"], false);
        assert_eq!(value["agents"]["max_depth"], 2);
        assert_eq!(value["skills"]["include_instructions"], false);
        assert!(codex_config(Some(r#"{"agents":true}"#)).is_err());
        assert!(codex_config(Some(r#"{"skills":true}"#)).is_err());
    }

    #[test]
    fn old_settings_default_to_isolated_subsessions_mode() {
        let mut value = serde_json::to_value(default_settings()).unwrap();
        value.as_object_mut().unwrap().remove("mode");
        let settings: DelegationSettings = serde_json::from_value(value).unwrap();
        assert_eq!(settings.mode, DelegationMode::Subsession);
        let mut value = serde_json::to_value(settings).unwrap();
        value["mode"] = serde_json::json!("subagent");
        let settings: DelegationSettings = serde_json::from_value(value).unwrap();
        assert_eq!(settings.mode, DelegationMode::Subagent);
    }

    #[test]
    fn targets_round_trip() {
        for text in [
            "inherit",
            "henia:venice:deepseek-v4",
            "henia:or:a/b:free",
            "agent:codex-acp",
            "agent:codex-acp:gpt-6",
        ] {
            assert_eq!(target_text(&parse_target(text).unwrap()), text);
        }
        assert_eq!(
            parse_target("henia:or:a/b:free").unwrap(),
            RunTarget::Henia {
                provider_id: "or".into(),
                model: "a/b:free".into()
            }
        );
        for bad in ["", "henia:venice", "henia::m", "agent:", "gpt-6"] {
            assert!(parse_target(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn modes_only_narrow() {
        use PermissionMode::*;
        assert_eq!(narrower(FullAccess, Ask), Ask);
        assert_eq!(narrower(Plan, FullAccess), Plan);
        assert_eq!(narrower(AcceptEdits, AcceptEdits), AcceptEdits);
    }

    #[test]
    fn project_rules_override_global_ones() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("t.db")).unwrap();
        assert_eq!(
            settings(&store, Some("p")).unwrap(),
            (default_settings(), false)
        );
        let global = DelegationSettings {
            max_concurrent: 5,
            ..default_settings()
        };
        save_settings(&store, None, &global).unwrap();
        assert_eq!(
            settings(&store, Some("p")).unwrap(),
            (global.clone(), false)
        );
        let own = DelegationSettings {
            max_depth: 1,
            ..default_settings()
        };
        save_settings(&store, Some("p"), &own).unwrap();
        assert_eq!(settings(&store, Some("p")).unwrap(), (own, true));
        assert_eq!(settings(&store, None).unwrap().0, global);
        assert!(save_settings(
            &store,
            None,
            &DelegationSettings {
                max_depth: 0,
                ..default_settings()
            }
        )
        .is_err());

        assert!(save_agent_type(
            &store,
            AgentType {
                name: "explorer".into(),
                ..builtin_types()[0].clone()
            }
        )
        .is_err());
        assert!(save_agent_type(
            &store,
            AgentType {
                name: crate::review::REVIEW_TYPE.into(),
                ..builtin_types()[0].clone()
            }
        )
        .is_err());
        let reviewer = AgentType {
            name: "reviewer".into(),
            builtin: true,
            ..builtin_types()[0].clone()
        };
        save_agent_type(&store, reviewer).unwrap();
        let types = agent_types(&store).unwrap();
        assert_eq!(types.len(), 3);
        assert!(!types[2].builtin);
    }
}
