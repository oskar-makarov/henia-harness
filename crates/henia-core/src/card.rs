//! The project card: a short description, conventions, commands, decisions and prohibitions.
//! A draft comes from the rule files and the repository, the user confirms it, and then it
//! goes into the prompt of every engine. It can be spread into the rule files of other tools,
//! always inside Henia's marked block and never over a block someone edited by hand.

use std::collections::HashMap;
use std::fs;
use std::path::Path;

use henia_protocol::{
    ProjectCard, PromptBlock, RuleActivation, RuleScope, SpreadApply, SpreadFile, SpreadStatus,
};

use crate::rules::{self, Rule, BLOCK_END, BLOCK_START};
use crate::store::Store;

/// Where "spread into formats" writes, relative to the project.
pub const TARGETS: [&str; 4] = [
    "AGENTS.md",
    "CLAUDE.md",
    ".cursor/rules/henia.mdc",
    ".github/copilot-instructions.md",
];

const MAX_ITEMS: usize = 8;
const MAX_LINE: usize = 160;

fn origin(project: &str) -> String {
    crate::workspace::origin_of(project).unwrap_or_else(|| project.to_string())
}

pub fn get(store: &Store, project: &str) -> Option<ProjectCard> {
    store
        .json_setting(&format!("card:{}", origin(project)))
        .ok()
        .flatten()
}

pub fn save(store: &Store, project: &str, card: &ProjectCard) -> Result<(), String> {
    let mut card = card.clone();
    for list in [
        &mut card.conventions,
        &mut card.commands,
        &mut card.decisions,
        &mut card.prohibitions,
    ] {
        list.iter_mut().for_each(|l| *l = l.trim().to_string());
        list.retain(|l| !l.is_empty());
    }
    card.description = card.description.trim().to_string();
    store.set_json_setting(&format!("card:{}", origin(project)), &card)
}

/// Adds a decision the agent proposed. A card that did not exist starts from the draft and
/// stays unconfirmed until the user looks at it.
pub fn add_decision(
    store: &Store,
    project: &str,
    rules: &[Rule],
    text: &str,
) -> Result<ProjectCard, String> {
    let text = text.trim();
    if text.is_empty() {
        return Err("The decision is empty.".into());
    }
    let mut card = get(store, project).unwrap_or_else(|| draft(Path::new(project), rules));
    if !card.decisions.iter().any(|d| d == text) {
        card.decisions.push(text.to_string());
    }
    save(store, project, &card)?;
    Ok(card)
}

/// A first card from the rule files that always apply and from the repository's files.
pub fn draft(project: &Path, rules: &[Rule]) -> ProjectCard {
    let mut card = ProjectCard {
        description: description(project),
        commands: commands(project),
        ..Default::default()
    };
    for rule in rules
        .iter()
        .filter(|r| r.used() && r.file.activation == RuleActivation::Always)
        .filter(|r| r.file.scope != RuleScope::Global)
    {
        for line in rule.text.lines() {
            let Some(item) = line
                .trim()
                .strip_prefix("- ")
                .or_else(|| line.trim().strip_prefix("* "))
            else {
                continue;
            };
            let item = item.trim();
            if item.is_empty() || item.chars().count() > MAX_LINE {
                continue;
            }
            let lower = item.to_lowercase();
            let forbids = ["never ", "do not ", "don't ", "no ", "avoid ", "must not "]
                .iter()
                .any(|w| lower.starts_with(w))
                || lower.contains(" never ");
            let list = if forbids {
                &mut card.prohibitions
            } else {
                &mut card.conventions
            };
            if list.len() < MAX_ITEMS && !list.iter().any(|l| l == item) {
                list.push(item.to_string());
            }
        }
    }
    card
}

fn description(project: &Path) -> String {
    let read = |name: &str| fs::read_to_string(project.join(name)).ok();
    if let Some(text) = read("README.md") {
        let text = rules::strip_block(&text.replace("\r\n", "\n"));
        let paragraph = text
            .split("\n\n")
            .map(str::trim)
            .find(|p| {
                !p.is_empty()
                    && !p.starts_with('#')
                    && !p.starts_with('[')
                    && !p.starts_with('<')
                    && !p.starts_with('!')
                    && !p.starts_with("```")
            })
            .unwrap_or_default();
        let line = paragraph.split_whitespace().collect::<Vec<_>>().join(" ");
        if !line.is_empty() {
            return line.chars().take(300).collect();
        }
    }
    if let Some(json) = read("package.json").and_then(|t| {
        serde_json::from_str::<serde_json::Value>(t.trim_start_matches('\u{feff}')).ok()
    }) {
        if let Some(d) = json["description"].as_str().filter(|d| !d.is_empty()) {
            return d.to_string();
        }
    }
    if let Some(toml) = read("Cargo.toml").and_then(|t| t.parse::<toml::Table>().ok()) {
        let d = toml
            .get("package")
            .or_else(|| toml.get("workspace").and_then(|w| w.get("package")))
            .and_then(|p| p.get("description"))
            .and_then(|d| d.as_str());
        if let Some(d) = d {
            return d.to_string();
        }
    }
    String::new()
}

fn commands(project: &Path) -> Vec<String> {
    let mut out = Vec::new();
    if project.join("Cargo.toml").is_file() {
        out.extend(["cargo build", "cargo test", "cargo fmt", "cargo clippy"].map(String::from));
    }
    if let Some(json) = fs::read_to_string(project.join("package.json"))
        .ok()
        .and_then(|t| {
            serde_json::from_str::<serde_json::Value>(t.trim_start_matches('\u{feff}')).ok()
        })
    {
        if let Some(scripts) = json["scripts"].as_object() {
            for name in ["dev", "build", "test", "lint", "typecheck", "format"] {
                if scripts.contains_key(name) {
                    out.push(if name == "test" {
                        "npm test".into()
                    } else {
                        format!("npm run {name}")
                    });
                }
            }
        }
    }
    if project.join("go.mod").is_file() {
        out.extend(["go build ./...", "go test ./..."].map(String::from));
    }
    if project.join("pyproject.toml").is_file() {
        out.push("pytest".into());
    }
    if let Ok(text) = fs::read_to_string(project.join("Makefile")) {
        for line in text.lines() {
            let Some((target, _)) = line.split_once(':') else {
                continue;
            };
            let plain = !target.is_empty()
                && target
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
            if plain && !line.starts_with('\t') && out.len() < MAX_ITEMS * 2 {
                out.push(format!("make {target}"));
            }
        }
    }
    out.truncate(MAX_ITEMS);
    out
}

/// The card as Markdown, the same in the prompt and in the files.
pub fn markdown(card: &ProjectCard) -> String {
    let mut parts = vec!["# Project card".to_string()];
    if !card.description.is_empty() {
        parts.push(card.description.clone());
    }
    for (title, list) in [
        ("Conventions", &card.conventions),
        ("Commands", &card.commands),
        ("Decisions", &card.decisions),
        ("Prohibitions", &card.prohibitions),
    ] {
        if !list.is_empty() {
            let items: Vec<String> = list.iter().map(|l| format!("- {l}")).collect();
            parts.push(format!("{title}:\n{}", items.join("\n")));
        }
    }
    parts.join("\n\n")
}

/// The card in the system message, once confirmed.
pub fn block(store: &Store, project: &str) -> Option<PromptBlock> {
    let card = get(store, project).filter(|c| c.confirmed)?;
    Some(PromptBlock {
        id: "card".into(),
        title: "Project card".into(),
        source: None,
        text: markdown(&card),
    })
}

fn spread_key(project: &str) -> String {
    format!("card_spread:{}", origin(project))
}

/// What Henia last wrote inside its block, by file: an edit by hand shows as a different text.
fn written(store: &Store, project: &str) -> HashMap<String, String> {
    store
        .json_setting(&spread_key(project))
        .ok()
        .flatten()
        .unwrap_or_default()
}

/// A file read for spreading: the text with LF only, and how to write it back.
struct Read {
    text: String,
    crlf: bool,
    bom: bool,
    hash: String,
    exists: bool,
}

fn read(path: &Path) -> Read {
    match fs::read(path) {
        Ok(bytes) => {
            let raw = String::from_utf8_lossy(&bytes).to_string();
            let bom = raw.starts_with('\u{feff}');
            let raw_text = raw.trim_start_matches('\u{feff}');
            Read {
                crlf: raw_text.contains("\r\n"),
                text: raw_text.replace("\r\n", "\n"),
                bom,
                hash: rules::sha256(&raw),
                exists: true,
            }
        }
        Err(_) => Read {
            text: String::new(),
            crlf: false,
            bom: false,
            hash: String::new(),
            exists: false,
        },
    }
}

/// The text between the markers, if the file has the block.
fn inner(text: &str) -> Option<(usize, usize, &str)> {
    let start = text.find(BLOCK_START)?;
    let end = text[start..].find(BLOCK_END)? + start;
    Some((
        start,
        end + BLOCK_END.len(),
        &text[start + BLOCK_START.len()..end],
    ))
}

fn plan(rel: &str, file: &Read, body: &str, last: Option<&String>) -> (SpreadStatus, String) {
    let block = format!("{BLOCK_START}\n{body}\n{BLOCK_END}");
    let new_inner = format!("\n{body}\n");
    if !file.exists {
        let text = if rel.ends_with(".mdc") {
            format!(
                "---\ndescription: Project card kept by Henia\nalwaysApply: true\n---\n{block}\n"
            )
        } else {
            format!("{block}\n")
        };
        return (SpreadStatus::Create, text);
    }
    match inner(&file.text) {
        Some((start, end, current)) => {
            if current == new_inner {
                return (SpreadStatus::Unchanged, file.text.clone());
            }
            // Only a block exactly as Henia wrote it may be replaced.
            if last.is_none_or(|hash| *hash != rules::sha256(current)) {
                return (SpreadStatus::Conflict, file.text.clone());
            }
            let text = format!("{}{block}{}", &file.text[..start], &file.text[end..]);
            (SpreadStatus::Update, text)
        }
        None => {
            let head = file.text.trim_end_matches('\n');
            let text = if head.is_empty() {
                format!("{block}\n")
            } else {
                format!("{head}\n\n{block}\n")
            };
            (SpreadStatus::Update, text)
        }
    }
}

fn restore(file: &Read, text: &str) -> String {
    let text = if file.crlf {
        text.replace('\n', "\r\n")
    } else {
        text.to_string()
    };
    if file.bom {
        format!("\u{feff}{text}")
    } else {
        text
    }
}

/// What spreading would do to each target. `before` and `after` are as on disk.
pub fn preview(store: &Store, project: &str) -> Result<Vec<SpreadFile>, String> {
    let card = get(store, project).ok_or("Save the project card first.")?;
    let body = markdown(&card);
    let last = written(store, project);
    Ok(TARGETS
        .iter()
        .map(|rel| {
            let file = read(&Path::new(project).join(rel));
            let (status, after) = plan(rel, &file, &body, last.get(*rel));
            SpreadFile {
                path: rel.to_string(),
                status,
                before: if file.exists {
                    restore(&file, &file.text)
                } else {
                    String::new()
                },
                after: restore(&file, &after),
                hash: file.hash,
            }
        })
        .collect())
}

/// Writes the chosen files of a preview. A file that changed since the preview, or whose
/// block was edited by hand, is not written and the error names it.
pub fn apply(
    store: &Store,
    project: &str,
    files: &[SpreadApply],
) -> Result<Vec<SpreadFile>, String> {
    let card = get(store, project).ok_or("Save the project card first.")?;
    let body = markdown(&card);
    let mut last = written(store, project);
    let mut refused = Vec::new();
    for want in files {
        let Some(rel) = TARGETS.iter().find(|t| **t == want.path) else {
            return Err(format!(
                "{} is not a file the card is spread into.",
                want.path
            ));
        };
        let path = Path::new(project).join(rel);
        let file = read(&path);
        if file.hash != want.hash {
            refused.push(format!("{rel} changed since the preview"));
            continue;
        }
        let (status, after) = plan(rel, &file, &body, last.get(*rel));
        match status {
            SpreadStatus::Conflict => {
                refused.push(format!("{rel} has a Henia block edited by hand"));
                continue;
            }
            SpreadStatus::Unchanged => {}
            SpreadStatus::Create | SpreadStatus::Update => {
                if let Some(parent) = path.parent() {
                    fs::create_dir_all(parent).map_err(|e| e.to_string())?;
                }
                fs::write(&path, restore(&file, &after)).map_err(|e| e.to_string())?;
            }
        }
        last.insert(rel.to_string(), rules::sha256(&format!("\n{body}\n")));
    }
    store.set_json_setting(&spread_key(project), &last)?;
    if !refused.is_empty() {
        return Err(format!("Not written: {}.", refused.join("; ")));
    }
    preview(store, project)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_package_json_with_a_byte_order_mark_is_read() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(
            dir.path().join("package.json"),
            "\u{feff}{\"description\":\"Tool\",\"scripts\":{\"test\":\"vitest\"}}",
        )
        .unwrap();
        assert_eq!(description(dir.path()), "Tool");
        assert_eq!(commands(dir.path()), ["npm test"]);
    }

    fn store() -> (tempfile::TempDir, Store) {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("henia.db")).unwrap();
        (dir, store)
    }

    fn card() -> ProjectCard {
        ProjectCard {
            description: "A harness.".into(),
            conventions: vec!["Use tabs.".into()],
            commands: vec!["cargo test".into()],
            decisions: vec!["SQLite for state.".into()],
            prohibitions: vec!["No force push.".into()],
            confirmed: true,
        }
    }

    fn apply_all(store: &Store, project: &str) -> Result<Vec<SpreadFile>, String> {
        let files: Vec<SpreadApply> = preview(store, project)?
            .into_iter()
            .map(|f| SpreadApply {
                path: f.path,
                hash: f.hash,
            })
            .collect();
        apply(store, project, &files)
    }

    #[test]
    fn spreads_into_every_format_keeping_manual_text() {
        let (_db, store) = store();
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().to_str().unwrap();
        fs::write(dir.path().join("AGENTS.md"), "# Mine\r\n\r\nKeep this.\r\n").unwrap();
        save(&store, project, &card()).unwrap();

        let files = preview(&store, project).unwrap();
        let status: Vec<SpreadStatus> = files.iter().map(|f| f.status).collect();
        use SpreadStatus::*;
        assert_eq!(status, [Update, Create, Create, Create]);
        apply_all(&store, project).unwrap();

        let agents = fs::read_to_string(dir.path().join("AGENTS.md")).unwrap();
        assert!(
            agents.starts_with("# Mine\r\n\r\nKeep this.\r\n\r\n<!-- henia:card -->\r\n"),
            "CRLF kept: {agents:?}"
        );
        assert!(!agents.replace("\r\n", "").contains('\n'));
        let mdc = fs::read_to_string(dir.path().join(".cursor/rules/henia.mdc")).unwrap();
        assert!(mdc.starts_with("---\ndescription: Project card kept by Henia\nalwaysApply: true\n---\n<!-- henia:card -->"));
        assert!(
            fs::read_to_string(dir.path().join(".github/copilot-instructions.md"))
                .unwrap()
                .contains("- No force push.")
        );

        // Again with the same card: nothing changes.
        let again = apply_all(&store, project).unwrap();
        assert!(again.iter().all(|f| f.status == Unchanged));
        assert_eq!(
            fs::read_to_string(dir.path().join("AGENTS.md")).unwrap(),
            agents
        );

        // Text outside the block edited by hand stays, the block follows the card.
        fs::write(
            dir.path().join("AGENTS.md"),
            agents.replace("Keep this.", "Keep this too."),
        )
        .unwrap();
        let mut changed = card();
        changed.decisions.push("Tauri 2.".into());
        save(&store, project, &changed).unwrap();
        apply_all(&store, project).unwrap();
        let agents = fs::read_to_string(dir.path().join("AGENTS.md")).unwrap();
        assert!(agents.contains("Keep this too.") && agents.contains("- Tauri 2."));
        assert_eq!(agents.matches("<!-- henia:card -->").count(), 1);
    }

    #[test]
    fn a_block_edited_by_hand_is_never_overwritten() {
        let (_db, store) = store();
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().to_str().unwrap();
        save(&store, project, &card()).unwrap();
        apply_all(&store, project).unwrap();
        let path = dir.path().join("CLAUDE.md");
        let edited = fs::read_to_string(&path)
            .unwrap()
            .replace("- Use tabs.", "- Use four spaces.");
        fs::write(&path, &edited).unwrap();

        let mut changed = card();
        changed.commands.push("npm test".into());
        save(&store, project, &changed).unwrap();
        let files = preview(&store, project).unwrap();
        let claude = files.iter().find(|f| f.path == "CLAUDE.md").unwrap();
        assert_eq!(claude.status, SpreadStatus::Conflict);
        assert_eq!(claude.after, edited);
        let error = apply_all(&store, project).unwrap_err();
        assert!(
            error.contains("CLAUDE.md has a Henia block edited by hand"),
            "{error}"
        );
        assert_eq!(fs::read_to_string(&path).unwrap(), edited);
        // The others were still written.
        assert!(fs::read_to_string(dir.path().join("AGENTS.md"))
            .unwrap()
            .contains("- npm test"));
    }

    #[test]
    fn a_file_changed_after_the_preview_is_not_written() {
        let (_db, store) = store();
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().to_str().unwrap();
        fs::write(dir.path().join("AGENTS.md"), "old").unwrap();
        save(&store, project, &card()).unwrap();
        let files: Vec<SpreadApply> = preview(&store, project)
            .unwrap()
            .into_iter()
            .map(|f| SpreadApply {
                path: f.path,
                hash: f.hash,
            })
            .collect();
        fs::write(dir.path().join("AGENTS.md"), "new by hand").unwrap();
        let error = apply(&store, project, &files).unwrap_err();
        assert!(error.contains("AGENTS.md changed since the preview"));
        assert_eq!(
            fs::read_to_string(dir.path().join("AGENTS.md")).unwrap(),
            "new by hand"
        );
    }

    #[test]
    fn draft_from_rules_and_repository() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path();
        fs::write(
            p.join("README.md"),
            "# Henia\n\n[![badge](x)](y)\n\nAn open desktop harness\nfor agents.\n",
        )
        .unwrap();
        fs::write(p.join("Cargo.toml"), "[workspace]\n").unwrap();
        fs::write(
            p.join("package.json"),
            r#"{"scripts":{"build":"vite build","test":"vitest","x":"y"}}"#,
        )
        .unwrap();
        fs::write(
            p.join("AGENTS.md"),
            "- Use cargo fmt.\n- Never push to main.\n- Do not commit secrets.\nProse line.\n",
        )
        .unwrap();
        let rules = rules::discover(p, None, "", &[]);
        let card = draft(p, &rules);
        assert_eq!(card.description, "An open desktop harness for agents.");
        assert_eq!(
            card.commands,
            [
                "cargo build",
                "cargo test",
                "cargo fmt",
                "cargo clippy",
                "npm run build",
                "npm test"
            ]
        );
        assert_eq!(card.conventions, ["Use cargo fmt."]);
        assert_eq!(
            card.prohibitions,
            ["Never push to main.", "Do not commit secrets."]
        );
        assert!(!card.confirmed);
    }

    #[test]
    fn the_card_reaches_the_prompt_only_when_confirmed() {
        let (_db, store) = store();
        let mut c = card();
        c.confirmed = false;
        save(&store, "/p", &c).unwrap();
        assert!(block(&store, "/p").is_none());
        c.confirmed = true;
        save(&store, "/p", &c).unwrap();
        let text = block(&store, "/p").unwrap().text;
        assert_eq!(text, "# Project card\n\nA harness.\n\nConventions:\n- Use tabs.\n\nCommands:\n- cargo test\n\nDecisions:\n- SQLite for state.\n\nProhibitions:\n- No force push.");
        let added = add_decision(&store, "/p", &[], "One click.").unwrap();
        assert_eq!(added.decisions.last().unwrap(), "One click.");
    }
}
