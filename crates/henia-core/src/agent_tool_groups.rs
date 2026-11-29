//! Groups of tools a request carries only once the session uses them: the embedded browser,
//! the app being built ("eyes") and hardware. Their definitions are large and most sessions
//! never call them, yet every request would send them. `load_tools` turns a group on; from
//! then on the session's requests carry it, so the tool list stays the same (and cached).

use henia_provider::ToolDef;
use serde_json::{json, Value};

use super::{browser_tool, eyes_tool, hardware_tool, Data};

pub(crate) const NAME: &str = "load_tools";

/// A group, its tools and what the model is told about it.
pub(crate) struct Group {
    pub id: &'static str,
    pub tools: &'static [&'static str],
    pub about: &'static str,
}

pub(crate) const GROUPS: [Group; 3] = [
    Group {
        id: "browser",
        tools: &browser_tool::NAMES,
        about: "the embedded browser the user sees: open a URL, click, type, screenshot, read text",
    },
    Group {
        id: "app",
        tools: &eyes_tool::NAMES,
        about: "see the app being built as it runs (web, desktop, Android, iOS, Flutter): open, screenshot with an element outline, act, layout check",
    },
    Group {
        id: "hardware",
        tools: &hardware_tool::NAMES,
        about: "boards and devices: serial ports, build and flash firmware, camera, MQTT, local network devices, simulators",
    },
];

pub(crate) fn def() -> ToolDef {
    let about: Vec<String> = GROUPS
        .iter()
        .map(|g| format!("`{}`: {}", g.id, g.about))
        .collect();
    ToolDef {
        name: NAME.into(),
        description: format!(
            "Turn on groups of tools that are left out until needed. They are available from your next step on, for the rest of the session. {}.",
            about.join("; ")
        ),
        parameters: json!({ "type": "object", "properties": {
            "groups": { "type": "array", "items": { "type": "string", "enum": GROUPS.iter().map(|g| g.id).collect::<Vec<_>>() } }
        }, "required": ["groups"] }),
    }
}

/// The groups a `load_tools` call asks for.
fn asked(arguments: &str) -> Vec<String> {
    serde_json::from_str::<Value>(arguments)
        .ok()
        .and_then(|v| v["groups"].as_array().cloned())
        .unwrap_or_default()
        .iter()
        .filter_map(|g| g.as_str().map(str::to_string))
        .collect()
}

/// The groups this session uses: it called one of their tools or turned them on, at any
/// point of the history (a compaction hides old calls from requests, not from here, so a
/// group never drops out in the middle of a task).
pub(crate) fn active(data: &Data) -> Vec<&'static str> {
    let calls = data.messages.iter().flat_map(|m| m.tool_calls.iter());
    let mut on: Vec<&'static str> = Vec::new();
    for call in calls {
        for group in &GROUPS {
            let named = group.tools.contains(&call.name.as_str());
            let loaded = call.name == NAME && asked(&call.arguments).iter().any(|g| g == group.id);
            if (named || loaded) && !on.contains(&group.id) {
                on.push(group.id);
            }
        }
    }
    // A list of allowed tools that names a group's tools asks for that group.
    if let Some(allowed) = &data.allowed_tools {
        for group in &GROUPS {
            if group.tools.iter().any(|t| allowed.iter().any(|a| a == t)) && !on.contains(&group.id)
            {
                on.push(group.id);
            }
        }
    }
    on
}

/// What a `load_tools` call answers.
pub(crate) fn run(arguments: &str) -> Result<String, String> {
    let asked = asked(arguments);
    let unknown: Vec<&String> = asked
        .iter()
        .filter(|g| GROUPS.iter().all(|group| group.id != g.as_str()))
        .collect();
    if asked.is_empty() || !unknown.is_empty() {
        return Err(format!(
            "Give `groups`, some of: {}.",
            GROUPS.iter().map(|g| g.id).collect::<Vec<_>>().join(", ")
        ));
    }
    let tools: Vec<&str> = GROUPS
        .iter()
        .filter(|g| asked.iter().any(|a| a == g.id))
        .flat_map(|g| g.tools.iter().copied())
        .collect();
    Ok(format!(
        "Turned on: {}. These tools are available from your next step.",
        tools.join(", ")
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn asked_groups_and_refusals() {
        assert!(run(r#"{"groups":["hardware"]}"#)
            .unwrap()
            .contains("serial"));
        assert!(run(r#"{"groups":["nope"]}"#).is_err());
        assert!(run("{}").is_err());
        assert_eq!(asked(r#"{"groups":["app","browser"]}"#), ["app", "browser"]);
    }
}
