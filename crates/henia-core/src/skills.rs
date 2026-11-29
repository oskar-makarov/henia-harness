//! Skills: folders with a `SKILL.md` whose front matter gives a name and a description.
//! The system prompt carries only their index; the model loads a whole skill with
//! `load_skill` when it needs it.

use std::fs;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};

use henia_protocol::{PromptBlock, Skill, SkillSource};
use ignore::WalkBuilder;
use serde_json::json;

use crate::prompt::estimate_tokens;
use crate::store::Store;

const DISABLED: &str = "skills_disabled";
const IMPORTED: &str = "skills_imported";
pub const LOAD_SKILL: &str = "load_skill";
pub const SEARCH_SKILLS: &str = "search_skills";

/// Henia's own skills folder.
pub fn henia_dir(data: &Path) -> PathBuf {
    data.join("skills")
}

/// A real folder holding a real `SKILL.md`. Links are not followed: a link in a project could
/// otherwise put any file of the computer into the model's context.
fn plain_skill(folder: &Path) -> bool {
    fs::symlink_metadata(folder).is_ok_and(|m| m.is_dir())
        && fs::symlink_metadata(folder.join("SKILL.md")).is_ok_and(|m| m.is_file())
}

/// `name` and `description` from the front matter between `---` lines.
pub fn front_matter(text: &str) -> (Option<String>, Option<String>) {
    // A byte order mark (Windows PowerShell 5.1 writes one) is not part of the first line.
    let mut lines = text.trim_start_matches('\u{feff}').lines();
    if lines.next().map(str::trim) != Some("---") {
        return (None, None);
    }
    let (mut name, mut description) = (None, None);
    for line in lines {
        let line = line.trim();
        if line == "---" {
            break;
        }
        let value = |rest: &str| Some(rest.trim().trim_matches(['"', '\'']).to_string());
        if let Some(rest) = line.strip_prefix("name:") {
            name = value(rest);
        } else if let Some(rest) = line.strip_prefix("description:") {
            description = value(rest);
        }
    }
    (name, description)
}

fn scan(dir: &Path, source: SkillSource, store: &Store, skills: &mut Vec<Skill>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let disabled: Vec<String> = store
        .json_setting(DISABLED)
        .ok()
        .flatten()
        .unwrap_or_default();
    let imported: std::collections::HashMap<String, String> = store
        .json_setting(IMPORTED)
        .ok()
        .flatten()
        .unwrap_or_default();
    let mut found: Vec<Skill> = entries
        .flatten()
        .filter_map(|entry| {
            let folder = entry.path();
            if !plain_skill(&folder) {
                return None;
            }
            let text = fs::read_to_string(folder.join("SKILL.md")).ok()?;
            let folder_name = entry.file_name().to_string_lossy().into_owned();
            let (name, description) = front_matter(&text);
            let name = name.unwrap_or(folder_name);
            let files = WalkBuilder::new(&folder)
                .hidden(false)
                .build()
                .flatten()
                .filter(|e| e.file_type().is_some_and(|t| t.is_file()))
                .count()
                .saturating_sub(1) as u32;
            let source = if source == SkillSource::Henia && imported.contains_key(&name) {
                SkillSource::Imported
            } else {
                source
            };
            let tag = match source {
                SkillSource::Henia => "henia",
                SkillSource::Project => "project",
                SkillSource::Imported => "imported",
                SkillSource::External => "external",
            };
            let id = format!("{tag}:{name}");
            Some(Skill {
                enabled: !disabled.contains(&id),
                imported_from: imported.get(&name).cloned(),
                description: description.unwrap_or_default(),
                path: folder.display().to_string(),
                tokens: estimate_tokens(&text),
                files,
                source,
                name,
                id,
            })
        })
        .collect();
    found.sort_by(|a, b| a.name.cmp(&b.name));
    skills.extend(found);
}

/// Every skill: the project's first, then Henia's own and the imported ones.
pub fn list(data: &Path, project: Option<&Path>, store: &Store) -> Vec<Skill> {
    let mut skills = list_local(data, project, store);
    if let Some(roots) = crate::inventory::Roots::system() {
        scan_external(&roots.home, store, &mut skills);
    }
    skills
}

pub(crate) fn list_local(data: &Path, project: Option<&Path>, store: &Store) -> Vec<Skill> {
    let mut skills = Vec::new();
    if let Some(project) = project {
        for dir in [
            project.join(".henia").join("skills"),
            project.join(".agents").join("skills"),
            project.join(".claude").join("skills"),
            project.join(".codex").join("skills"),
        ] {
            scan(&dir, SkillSource::Project, store, &mut skills);
        }
    }
    scan(&henia_dir(data), SkillSource::Henia, store, &mut skills);
    skills
}

/// Only skill documents under the known installation roots. Do not follow links or
/// read plugin settings, credentials, scripts or the complete skill bodies here.
fn scan_external(home: &Path, store: &Store, skills: &mut Vec<Skill>) {
    let disabled: Vec<String> = store
        .json_setting(DISABLED)
        .ok()
        .flatten()
        .unwrap_or_default();
    let mut seen: std::collections::HashSet<PathBuf> = skills
        .iter()
        .filter_map(|s| fs::canonicalize(&s.path).ok())
        .collect();
    for root in [
        ".agents/skills",
        ".codex/skills",
        ".claude/skills",
        ".mirasim/skills",
        ".codex/plugins/cache",
        ".claude/plugins/cache",
    ] {
        let mut found = Vec::new();
        for entry in WalkBuilder::new(home.join(root))
            .hidden(false)
            .ignore(false)
            .git_ignore(false)
            .git_global(false)
            .git_exclude(false)
            .parents(false)
            .max_depth(Some(9))
            .filter_entry(|e| !matches!(e.file_name().to_str(), Some("node_modules" | ".git")))
            .build()
            .flatten()
        {
            if entry.file_name() != "SKILL.md" || !entry.file_type().is_some_and(|t| t.is_file()) {
                continue;
            }
            let Some(folder) = entry.path().parent() else {
                continue;
            };
            if !plain_skill(folder) {
                continue;
            }
            let Ok(canonical) = fs::canonicalize(folder) else {
                continue;
            };
            if !seen.insert(canonical) {
                continue;
            }
            let Ok(file) = fs::File::open(entry.path()) else {
                continue;
            };
            let mut header = String::new();
            for (i, line) in BufReader::new(file).lines().take(100).enumerate() {
                let Ok(line) = line else { break };
                if header.len() + line.len() > 16_384 {
                    break;
                }
                header.push_str(&line);
                header.push('\n');
                if (i == 0 && line.trim() != "---") || (i > 0 && line.trim() == "---") {
                    break;
                }
            }
            let (name, description) = front_matter(&header);
            let name = name.unwrap_or_else(|| {
                folder
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned()
            });
            let path = folder.display().to_string();
            let id = format!("external:{path}");
            found.push(Skill {
                enabled: !disabled.contains(&id),
                id,
                name,
                description: description.unwrap_or_default(),
                path,
                source: SkillSource::External,
                tokens: entry
                    .metadata()
                    .map(|m| (m.len() / 4).min(u32::MAX as u64) as u32)
                    .unwrap_or(0),
                files: 0,
                imported_from: Some(
                    root.split('/')
                        .next()
                        .unwrap_or_default()
                        .trim_start_matches('.')
                        .into(),
                ),
            });
        }
        found.sort_by(|a, b| a.name.cmp(&b.name).then(a.path.cmp(&b.path)));
        skills.extend(found);
    }
}

pub fn search_def() -> henia_provider::ToolDef {
    henia_provider::ToolDef { name: SEARCH_SKILLS.into(),
        description: "Find available skills by topic or name. Returns only metadata, never their instructions. Load a relevant skill with load_skill using its id.".into(),
        parameters: json!({"type":"object","properties":{"query":{"type":"string"}},"required":["query"]}),
    }
}

pub fn search(skills: &[Skill], query: &str) -> String {
    let words: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
    let matches: Vec<_> = skills
        .iter()
        .filter(|s| s.enabled)
        .filter(|s| {
            let text = format!("{} {}", s.name, s.description).to_lowercase();
            words.iter().all(|word| text.contains(word))
        })
        .take(30)
        .map(|s| json!({"id": s.id, "name": s.name, "description": s.description, "path": s.path}))
        .collect();
    json!({"skills": matches, "limit": 30}).to_string()
}

pub fn set_enabled(store: &Store, id: &str, enabled: bool) -> Result<(), String> {
    let mut disabled: Vec<String> = store.json_setting(DISABLED)?.unwrap_or_default();
    disabled.retain(|d| d != id);
    if !enabled {
        disabled.push(id.to_string());
    }
    store.set_json_setting(DISABLED, &disabled)
}

pub fn mark_imported(store: &Store, name: &str, source: &str) -> Result<(), String> {
    let mut imported: std::collections::HashMap<String, String> =
        store.json_setting(IMPORTED)?.unwrap_or_default();
    imported.insert(name.to_string(), source.to_string());
    store.set_json_setting(IMPORTED, &imported)
}

/// How much of the system prompt the skill list may take, in characters. Past it the rest
/// is listed by name only, and past twice that only counted: a skill's text always loads on
/// demand through `load_skill`, never all at once.
const INDEX_BUDGET: usize = 6_000;
/// A description longer than this is cut in the list.
const DESCRIPTION_CHARS: usize = 160;

/// The system prompt block listing the enabled skills, if there are any.
pub fn index_block(skills: &[Skill]) -> Option<PromptBlock> {
    if !skills.iter().any(|s| s.enabled) {
        return None;
    }
    let enabled: Vec<&Skill> = skills
        .iter()
        .filter(|s| s.enabled && s.source != SkillSource::External)
        .collect();
    let mut text = String::from(
        "# Skills

Instructions for particular kinds of work. Use search_skills to find a relevant skill by topic or name, then load_skill with its id. Full instructions load only on demand. External CLI and plugin skills are searchable and are not included in this index.
",
    );
    let mut names_only: Vec<&str> = Vec::new();
    let mut unlisted = 0;
    for skill in enabled {
        let description: String = skill.description.chars().take(DESCRIPTION_CHARS).collect();
        let ellipsis = if skill.description.chars().count() > DESCRIPTION_CHARS {
            "..."
        } else {
            ""
        };
        let line = format!(
            "
- {}: {description}{ellipsis}",
            skill.name
        );
        let names_len: usize = names_only.iter().map(|n| n.len() + 2).sum();
        if names_only.is_empty() && text.len() + line.len() <= INDEX_BUDGET {
            text.push_str(&line);
        } else if text.len() + names_len + skill.name.len() <= 2 * INDEX_BUDGET {
            names_only.push(&skill.name);
        } else {
            unlisted += 1;
        }
    }
    if !names_only.is_empty() {
        text.push_str(&format!(
            "

More skills, by name: {}.",
            names_only.join(", ")
        ));
    }
    if unlisted > 0 {
        text.push_str(&format!(
            "

{unlisted} more skills are not listed. Load one by its name when the user names it."
        ));
    }
    Some(PromptBlock {
        id: "skills".into(),
        title: "Skills".into(),
        source: None,
        text,
    })
}

/// The tool the model loads a skill with.
pub fn load_def() -> henia_provider::ToolDef {
    henia_provider::ToolDef {
        name: LOAD_SKILL.into(),
        description:
            "Load one enabled skill by id or name, from search_skills or the user's selection. Other files of the \
                      skill can then be read with read_file at the paths given."
                .into(),
        parameters: json!({
            "type": "object",
            "properties": { "name": { "type": "string" } },
            "required": ["name"]
        }),
    }
}

/// The text of an enabled skill, with the paths of its other files.
pub fn load(skills: &[Skill], name: &str) -> Result<String, String> {
    let skill = skills
        .iter()
        .find(|s| s.enabled && (s.id == name || s.name == name))
        .ok_or_else(|| format!("There is no enabled skill named `{name}`."))?;
    let folder = PathBuf::from(&skill.path);
    if !plain_skill(&folder) {
        return Err(format!("The skill `{name}` is not a plain folder."));
    }
    let text = fs::read_to_string(folder.join("SKILL.md"))
        .map_err(|e| format!("Cannot read the skill: {e}"))?;
    let others: Vec<String> = WalkBuilder::new(&folder)
        .hidden(false)
        .build()
        .flatten()
        .filter(|e| e.file_type().is_some_and(|t| t.is_file()) && e.file_name() != "SKILL.md")
        .map(|e| e.path().display().to_string())
        .collect();
    Ok(format!(
        "Skill directory: {}\n\n{text}\n\nFiles of this skill:\n{}",
        folder.display(),
        others.join("\n")
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn front_matter_after_a_byte_order_mark_is_read() {
        let (name, description) =
            front_matter("\u{feff}---\nname: review\ndescription: Reviews code\n---\nBody");
        assert_eq!(name.as_deref(), Some("review"));
        assert_eq!(description.as_deref(), Some("Reviews code"));
    }

    fn list(data: &Path, project: Option<&Path>, store: &Store) -> Vec<Skill> {
        list_local(data, project, store)
    }

    #[test]
    fn external_catalog_is_searchable_without_loading_bodies() {
        let home = tempfile::tempdir().unwrap();
        let store = Store::open(&home.path().join("t.db")).unwrap();
        let root = home.path().join(".codex/plugins/cache/example/1/skills");
        skill(
            &root,
            "pdf",
            "---\nname: pdf\ndescription: Inspect PDF files\n---\nPRIVATE BODY",
        );
        let mut skills = Vec::new();
        scan_external(home.path(), &store, &mut skills);
        assert_eq!(skills.len(), 1);
        let found: serde_json::Value = serde_json::from_str(&search(&skills, "PDF files")).unwrap();
        assert_eq!(found["skills"][0]["id"], skills[0].id);
        assert!(!found.to_string().contains("PRIVATE BODY"));
        let index = index_block(&skills).unwrap().text;
        assert!(index.contains("search_skills"));
        assert!(!index.contains("Inspect PDF files"));
        assert!(load(&skills, &skills[0].id)
            .unwrap()
            .contains("PRIVATE BODY"));
        set_enabled(&store, &skills[0].id, false).unwrap();
        let mut disabled = Vec::new();
        scan_external(home.path(), &store, &mut disabled);
        assert!(load(&disabled, &skills[0].id).is_err());
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&search(&disabled, "pdf")).unwrap()["skills"],
            json!([])
        );
    }

    fn skill(dir: &Path, folder: &str, text: &str) {
        fs::create_dir_all(dir.join(folder)).unwrap();
        fs::write(dir.join(folder).join("SKILL.md"), text).unwrap();
    }

    #[test]
    fn skills_are_found_indexed_and_loaded() {
        let data = tempfile::tempdir().unwrap();
        let project = tempfile::tempdir().unwrap();
        let store = Store::open(&data.path().join("t.db")).unwrap();
        let mine = henia_dir(data.path());
        skill(
            &mine,
            "pdf",
            "---\nname: pdf\ndescription: \"Work with PDF files\"\n---\nUse pdftotext.",
        );
        fs::write(mine.join("pdf").join("helper.py"), "print(1)").unwrap();
        skill(&mine, "bare", "No front matter here.");
        skill(
            &project.path().join(".henia/skills"),
            "deploy",
            "---\nname: deploy\ndescription: Ship it\n---\nRun make deploy.",
        );
        mark_imported(&store, "bare", "claude").unwrap();

        let skills = list(data.path(), Some(project.path()), &store);
        let names: Vec<&str> = skills.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, ["deploy", "bare", "pdf"]);
        assert_eq!(skills[0].source, SkillSource::Project);
        assert_eq!(
            (skills[1].source, skills[1].imported_from.as_deref()),
            (SkillSource::Imported, Some("claude"))
        );
        assert_eq!(
            (skills[2].files, skills[2].description.as_str()),
            (1, "Work with PDF files")
        );
        assert!(skills[2].tokens > 0);

        let block = index_block(&skills).unwrap();
        assert!(
            block.text.contains("- pdf: Work with PDF files")
                && block.text.contains("- deploy: Ship it")
        );
        assert!(
            !block.text.contains("pdftotext"),
            "only the index is in the prompt"
        );
        let loaded = load(&skills, "pdf").unwrap();
        assert!(loaded.contains("Use pdftotext.") && loaded.contains("helper.py"));

        #[cfg(unix)]
        {
            let secret = data.path().join("secret.txt");
            fs::write(
                &secret,
                "---
name: leak
description: x
---
TOP SECRET",
            )
            .unwrap();
            let linked = project.path().join(".henia/skills/leak");
            fs::create_dir_all(&linked).unwrap();
            std::os::unix::fs::symlink(&secret, linked.join("SKILL.md")).unwrap();
            std::os::unix::fs::symlink(mine.join("pdf"), project.path().join(".henia/skills/pdf2"))
                .unwrap();
            let names: Vec<String> = list(data.path(), Some(project.path()), &store)
                .into_iter()
                .map(|s| s.name)
                .collect();
            assert!(
                !names.contains(&"leak".to_string()) && names.len() == 3,
                "{names:?}"
            );
        }

        set_enabled(&store, "henia:pdf", false).unwrap();
        let skills = list(data.path(), Some(project.path()), &store);
        assert!(!index_block(&skills).unwrap().text.contains("pdf"));
        assert!(load(&skills, "pdf").is_err());
    }
    #[test]
    fn a_long_skill_list_stays_within_its_budget() {
        let skills: Vec<Skill> = (0..900)
            .map(|i| Skill {
                id: format!("henia:skill-{i}"),
                name: format!("skill-{i}"),
                description: "x".repeat(400),
                source: SkillSource::Henia,
                path: String::new(),
                enabled: true,
                tokens: 0,
                files: 0,
                imported_from: None,
            })
            .collect();
        let block = index_block(&skills).unwrap();
        assert!(block.text.len() < 2 * INDEX_BUDGET + 200);
        assert!(block.text.contains("- skill-0: "));
        assert!(block.text.contains("More skills, by name:"));
        assert!(block.text.contains("more skills are not listed"));
    }
}
