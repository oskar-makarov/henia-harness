//! Response styles: how the agent writes its answers. Built-in ones and the user's own; a
//! default for every session and a choice per session.

use henia_protocol::{PromptBlock, ResponseStyle, StyleSettings, StylesView};

use crate::store::Store;

const KEY: &str = "response_styles";
/// A session that wants no style even though there is a default.
pub const NONE: &str = "none";

pub fn builtin() -> Vec<ResponseStyle> {
    [
        (
            "concise",
            "Answer briefly. Give the result first, then only what the user needs to act on it. No preamble and no repeating the question. Prefer a short list to a paragraph.",
        ),
        (
            "detailed",
            "Answer in full. Say what you did and why, which alternatives you weighed and what they cost, and how the user can check the result.",
        ),
        (
            "teaching",
            "Teach while you work. Explain the idea behind each step in plain words, point out what the user can learn from the code, and when it fits end with one small thing to try on their own.",
        ),
    ]
    .into_iter()
    .map(|(id, text)| ResponseStyle {
        id: id.into(),
        name: String::new(),
        instructions: text.into(),
    })
    .collect()
}

pub fn settings(store: &Store) -> StyleSettings {
    store.json_setting(KEY).ok().flatten().unwrap_or_default()
}

pub fn set(store: &Store, settings: &StyleSettings) -> Result<(), String> {
    let mut settings = settings.clone();
    settings
        .custom
        .retain(|s| !s.id.trim().is_empty() && !s.instructions.trim().is_empty());
    if settings
        .custom
        .iter()
        .any(|s| s.id == NONE || builtin().iter().any(|b| b.id == s.id))
    {
        return Err("A style of your own needs a name of its own.".into());
    }
    store.set_json_setting(KEY, &settings)
}

pub fn view(store: &Store) -> StylesView {
    StylesView {
        settings: settings(store),
        builtin: builtin(),
    }
}

/// The style a session answers in: its own choice, else the default.
pub fn resolve(store: &Store, session: Option<&str>) -> Option<ResponseStyle> {
    let settings = settings(store);
    let id = session.map(str::to_string).or(settings.default.clone())?;
    builtin()
        .into_iter()
        .chain(settings.custom)
        .find(|s| s.id == id)
}

pub fn block(store: &Store, session: Option<&str>) -> Option<PromptBlock> {
    let style = resolve(store, session)?;
    Some(PromptBlock {
        id: "style".into(),
        title: "Response style".into(),
        source: None,
        text: format!("# Response style\n\n{}", style.instructions.trim()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_choice_wins_over_the_default() {
        let db = tempfile::tempdir().unwrap();
        let store = Store::open(&db.path().join("h.db")).unwrap();
        assert!(block(&store, None).is_none());
        let custom = ResponseStyle {
            id: "pirate".into(),
            name: "Pirate".into(),
            instructions: "Talk like a pirate.".into(),
        };
        set(
            &store,
            &StyleSettings {
                default: Some("concise".into()),
                custom: vec![custom],
            },
        )
        .unwrap();
        assert!(block(&store, None)
            .unwrap()
            .text
            .starts_with("# Response style\n\nAnswer briefly."));
        assert_eq!(
            block(&store, Some("pirate")).unwrap().text,
            "# Response style\n\nTalk like a pirate."
        );
        assert!(block(&store, Some(NONE)).is_none());
        let clash = ResponseStyle {
            id: "concise".into(),
            name: "x".into(),
            instructions: "y".into(),
        };
        assert!(set(
            &store,
            &StyleSettings {
                default: None,
                custom: vec![clash]
            }
        )
        .is_err());
    }

    #[test]
    fn built_in_styles_have_no_long_dashes() {
        for style in builtin() {
            assert!(
                !style.instructions.contains(['\u{2014}', '\u{2013}']),
                "{}",
                style.id
            );
        }
    }
}
