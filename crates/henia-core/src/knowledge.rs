//! Project knowledge: files and folders attached to every session of a project. Pinned ones
//! go into the system message up to a token limit, the others are listed for the agent to
//! read when it needs them.

use std::fs;
use std::path::Path;

use henia_protocol::{KnowledgeEntry, KnowledgeMode, KnowledgeView, ProjectKnowledge, PromptBlock};

use crate::prompt::estimate_tokens;
use crate::store::Store;

/// Files bigger than this are not read as knowledge.
const MAX_FILE: u64 = 512 * 1024;
/// Files taken from one folder.
const MAX_FILES: usize = 200;

fn key(project: &str) -> String {
    let project = crate::workspace::origin_of(project).unwrap_or_else(|| project.to_string());
    format!("knowledge:{project}")
}

pub fn get(store: &Store, project: &str) -> ProjectKnowledge {
    store
        .json_setting(&key(project))
        .ok()
        .flatten()
        .unwrap_or_default()
}

pub fn set(store: &Store, project: &str, knowledge: &ProjectKnowledge) -> Result<(), String> {
    let mut knowledge = knowledge.clone();
    for item in &mut knowledge.items {
        item.path = item
            .path
            .trim()
            .replace('\\', "/")
            .trim_end_matches('/')
            .to_string();
    }
    knowledge.items.retain(|i| !i.path.is_empty());
    knowledge.items.dedup_by(|a, b| a.path == b.path);
    store.set_json_setting(&key(project), &knowledge)
}

/// The text files of an item, as `(relative path, text)`. `None` when it is not there or
/// leaves the project.
fn texts(project: &Path, rel: &str) -> Option<Vec<(String, String)>> {
    let (path, inside) = crate::tools::resolve(project, rel);
    if !inside || !path.exists() {
        return None;
    }
    let read = |p: &Path| -> Option<String> {
        if fs::metadata(p).ok()?.len() > MAX_FILE {
            return None;
        }
        let bytes = fs::read(p).ok()?;
        (!bytes.contains(&0)).then(|| String::from_utf8_lossy(&bytes).replace("\r\n", "\n"))
    };
    let rel_of = |p: &Path| {
        p.strip_prefix(project)
            .map(|r| r.to_string_lossy().replace('\\', "/"))
            .unwrap_or_default()
    };
    if path.is_file() {
        return Some(
            read(&path)
                .map(|t| vec![(rel_of(&path), t)])
                .unwrap_or_default(),
        );
    }
    let mut files: Vec<_> = ignore::WalkBuilder::new(&path)
        .build()
        .flatten()
        .filter(|e| e.file_type().is_some_and(|t| t.is_file()))
        .map(|e| e.into_path())
        .collect();
    files.sort();
    Some(
        files
            .iter()
            .take(MAX_FILES)
            .filter_map(|p| read(p).map(|t| (rel_of(p), t)))
            .collect(),
    )
}

/// The pinned text in order, cut at the limit, and the entries as the settings show them.
fn gather(project: &Path, knowledge: &ProjectKnowledge) -> (Vec<String>, KnowledgeView) {
    let mut budget = knowledge.token_limit;
    let mut pinned = Vec::new();
    let mut entries = Vec::new();
    let mut pinned_tokens = 0;
    for item in &knowledge.items {
        let files = texts(project, &item.path);
        let mut entry = KnowledgeEntry {
            path: item.path.clone(),
            mode: item.mode,
            tokens: 0,
            missing: files.is_none(),
            cut: false,
        };
        for (rel, text) in files.unwrap_or_default() {
            let tokens = estimate_tokens(&text);
            entry.tokens += tokens;
            if item.mode != KnowledgeMode::Pinned {
                continue;
            }
            if tokens > budget {
                entry.cut = true;
                if budget > 0 {
                    let part: String = text.chars().take(budget as usize * 4).collect();
                    pinned.push(format!("## {rel}\n\n{part}\n\n[Cut at the token limit. Read the file for the rest.]"));
                    pinned_tokens += budget;
                    budget = 0;
                }
                continue;
            }
            budget -= tokens;
            pinned_tokens += tokens;
            pinned.push(format!("## {rel}\n\n{}", text.trim_end()));
        }
        entries.push(entry);
    }
    (
        pinned,
        KnowledgeView {
            knowledge: knowledge.clone(),
            entries,
            pinned_tokens,
        },
    )
}

pub fn view(store: &Store, project: &str) -> KnowledgeView {
    gather(Path::new(project), &get(store, project)).1
}

pub fn block(store: &Store, project: &str) -> Option<PromptBlock> {
    let knowledge = get(store, project);
    if knowledge.items.is_empty() {
        return None;
    }
    let (pinned, view) = gather(Path::new(project), &knowledge);
    let listed: Vec<String> = view
        .entries
        .iter()
        .filter(|e| e.mode == KnowledgeMode::OnDemand && !e.missing)
        .map(|e| format!("- {} (about {} tokens)", e.path, e.tokens))
        .collect();
    let mut parts = vec!["# Project knowledge".to_string()];
    if !pinned.is_empty() {
        parts.push("The user attached these files to every session of the project.".into());
        parts.extend(pinned);
    }
    if !listed.is_empty() {
        parts.push(format!(
            "Read these with read_file when the task needs them:\n{}",
            listed.join("\n")
        ));
    }
    (parts.len() > 1).then(|| PromptBlock {
        id: "knowledge".into(),
        title: "Project knowledge".into(),
        source: None,
        text: parts.join("\n\n"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use henia_protocol::KnowledgeItem;

    #[test]
    fn pinned_text_stops_at_the_limit_and_the_rest_is_listed() {
        let db = tempfile::tempdir().unwrap();
        let store = Store::open(&db.path().join("h.db")).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path();
        fs::create_dir_all(p.join("docs")).unwrap();
        fs::write(p.join("docs/a.md"), "a".repeat(40)).unwrap();
        fs::write(p.join("docs/b.md"), "b".repeat(400)).unwrap();
        fs::write(p.join("spec.md"), "the spec").unwrap();
        let project = p.to_str().unwrap();
        let knowledge = ProjectKnowledge {
            items: vec![
                KnowledgeItem {
                    path: "docs/".into(),
                    mode: KnowledgeMode::Pinned,
                },
                KnowledgeItem {
                    path: "spec.md".into(),
                    mode: KnowledgeMode::OnDemand,
                },
                KnowledgeItem {
                    path: "gone.md".into(),
                    mode: KnowledgeMode::Pinned,
                },
                KnowledgeItem {
                    path: "../outside".into(),
                    mode: KnowledgeMode::Pinned,
                },
            ],
            token_limit: 30,
        };
        set(&store, project, &knowledge).unwrap();
        let view = view(&store, project);
        assert_eq!(view.entries[0].path, "docs");
        assert_eq!((view.entries[0].tokens, view.entries[0].cut), (110, true));
        assert_eq!(view.pinned_tokens, 30);
        assert!(view.entries[2].missing && view.entries[3].missing);

        let text = block(&store, project).unwrap().text;
        assert!(text.contains(&format!("## docs/a.md\n\n{}", "a".repeat(40))));
        assert!(text.contains(&format!("## docs/b.md\n\n{}\n\n[Cut", "b".repeat(80))));
        assert!(text.contains("- spec.md (about 2 tokens)"));
        assert!(!text.contains("the spec"));
    }
}
