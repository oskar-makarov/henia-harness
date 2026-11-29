//! Rule files of every harness Henia knows: AGENTS.md, CLAUDE.md, GEMINI.md, Cursor, Copilot,
//! Windsurf, Cline, Roo, Aider and Junie, in the project, in its subfolders and in the
//! user's home. The paths and keys follow each tool's own documentation (checked 2026-11).
//!
//! What goes where: rules that always apply go into the system message, rules for some
//! files are attached to the first read or edit of a matching file, rules the agent picks
//! by description are listed with their path, manual rules are only listed.

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

use globset::{GlobBuilder, GlobSet, GlobSetBuilder};
use henia_protocol::{PromptBlock, RuleActivation, RuleFile, RuleFormat, RuleScope};
use sha2::{Digest, Sha256};

use crate::store::Store;

/// Henia's own block in a rule file, written by spreading the project card. It is never read
/// back as a rule: the card goes to the model by itself.
pub const BLOCK_START: &str = "<!-- henia:card -->";
pub const BLOCK_END: &str = "<!-- /henia:card -->";

/// More than this of one file is cut.
const MAX_CHARS: usize = 24_000;
/// How deep subfolders are searched for AGENTS.md, CLAUDE.md and GEMINI.md.
const MAX_DEPTH: usize = 6;

/// A rule file and its text without frontmatter and without Henia's block.
#[derive(Debug, Clone)]
pub struct Rule {
    pub file: RuleFile,
    pub text: String,
}

impl Rule {
    /// Goes to the model: on and not a repeat of another file.
    pub fn used(&self) -> bool {
        self.file.enabled && self.file.skipped.is_none()
    }
}

/// Single files in the project folder, in the order they go into the prompt.
const PROJECT_FILES: &[(&str, RuleFormat)] = &[
    ("AGENTS.md", RuleFormat::Agents),
    ("CLAUDE.md", RuleFormat::Claude),
    (".claude/CLAUDE.md", RuleFormat::Claude),
    ("CLAUDE.local.md", RuleFormat::Claude),
    ("GEMINI.md", RuleFormat::Gemini),
    (".cursorrules", RuleFormat::CursorLegacy),
    (".github/copilot-instructions.md", RuleFormat::Copilot),
    (".windsurfrules", RuleFormat::WindsurfLegacy),
    (".windsurf/global_rules.md", RuleFormat::Windsurf),
    (".devin/global_rules.md", RuleFormat::Windsurf),
    (".clinerules", RuleFormat::Cline),
    ("CONVENTIONS.md", RuleFormat::Conventions),
    (".junie/AGENTS.md", RuleFormat::Junie),
    (".junie/guidelines.md", RuleFormat::Junie),
];

/// Folders of rule files: the folder, the file ending, whether subfolders count.
const PROJECT_DIRS: &[(&str, &str, RuleFormat, bool)] = &[
    (".cursor/rules", ".mdc", RuleFormat::Cursor, true),
    (
        ".github/instructions",
        ".instructions.md",
        RuleFormat::CopilotPath,
        true,
    ),
    (".windsurf/rules", ".md", RuleFormat::Windsurf, false),
    (".devin/rules", ".md", RuleFormat::Windsurf, false),
    (".clinerules", ".md", RuleFormat::Cline, false),
    (".cline/rules", ".md", RuleFormat::Cline, false),
    (".roo/rules", "", RuleFormat::Roo, true),
    (".claude/rules", ".md", RuleFormat::Claude, true),
];

/// Names that a subfolder may have for its own instructions.
const NESTED: &[(&str, RuleFormat)] = &[
    ("AGENTS.md", RuleFormat::Agents),
    ("CLAUDE.md", RuleFormat::Claude),
    ("GEMINI.md", RuleFormat::Gemini),
];

/// The user's own files for all projects, by the home folder.
pub fn global_files(home: &Path) -> Vec<(PathBuf, RuleFormat)> {
    vec![
        (home.join(".claude").join("CLAUDE.md"), RuleFormat::Claude),
        (home.join(".codex").join("AGENTS.md"), RuleFormat::Agents),
        (home.join(".gemini").join("GEMINI.md"), RuleFormat::Gemini),
    ]
}

/// The rule files an external agent reads by itself, by its id: Henia does not send them
/// again. An agent Henia does not know gets every file.
pub fn read_by_agent(agent_id: &str) -> Vec<RuleFormat> {
    let id = agent_id.to_ascii_lowercase();
    let mut formats = Vec::new();
    if id.contains("claude") {
        formats.push(RuleFormat::Claude);
    }
    if id.contains("codex") {
        formats.push(RuleFormat::Agents);
    }
    if id.contains("gemini") {
        formats.push(RuleFormat::Gemini);
    }
    formats
}

fn setting_key(project: &str) -> String {
    let project = crate::workspace::origin_of(project).unwrap_or_else(|| project.to_string());
    format!("rules_off:{project}")
}

/// The user's global files are turned off once for every project.
const GLOBAL_OFF: &str = "rules_off_global";

fn list(store: &Store, key: &str) -> Vec<String> {
    store.json_setting(key).ok().flatten().unwrap_or_default()
}

/// Paths the user turned off: the project's files and the global ones.
pub fn disabled(store: &Store, project: &str) -> Vec<String> {
    let mut off = list(store, &setting_key(project));
    off.extend(list(store, GLOBAL_OFF));
    off
}

/// A path outside the project is one of the user's global files.
pub fn set_enabled(store: &Store, project: &str, path: &str, enabled: bool) -> Result<(), String> {
    let global = !Path::new(path).starts_with(project);
    let key = if global {
        GLOBAL_OFF.to_string()
    } else {
        setting_key(project)
    };
    let mut off = list(store, &key);
    off.retain(|p| p != path);
    if !enabled {
        off.push(path.to_string());
    }
    store.set_json_setting(&key, &off)
}

/// Every rule file, project ones first. `base` is the base prompt: a global file already
/// imported into it is listed but not sent again.
pub fn discover(project: &Path, home: Option<&Path>, base: &str, off: &[String]) -> Vec<Rule> {
    let mut found: Vec<(PathBuf, RuleFormat, RuleScope)> = Vec::new();
    if let Some(home) = home {
        for (path, format) in global_files(home) {
            if path.is_file() {
                found.push((path, format, RuleScope::Global));
            }
        }
    }
    for (name, format) in PROJECT_FILES {
        let path = project.join(name);
        if path.is_file() {
            found.push((path, *format, RuleScope::Project));
        }
    }
    for (dir, ending, format, deep) in PROJECT_DIRS {
        let mut files = Vec::new();
        collect(&project.join(dir), ending, *deep, &mut files);
        files.sort_by_key(|p| p.to_string_lossy().to_lowercase());
        found.extend(files.into_iter().map(|p| (p, *format, RuleScope::Project)));
    }
    // Rules of Roo's modes, `.roo/rules-<mode>/`.
    if let Ok(entries) = fs::read_dir(project.join(".roo")) {
        let mut dirs: Vec<PathBuf> = entries
            .flatten()
            .map(|e| e.path())
            .filter(|p| {
                p.is_dir()
                    && p.file_name()
                        .is_some_and(|n| n.to_string_lossy().starts_with("rules-"))
            })
            .collect();
        dirs.sort();
        for dir in dirs {
            let mut files = Vec::new();
            collect(&dir, "", true, &mut files);
            files.sort();
            found.extend(
                files
                    .into_iter()
                    .map(|p| (p, RuleFormat::Roo, RuleScope::Project)),
            );
        }
    }
    // Roo reads `.roorules` only while its folder has no rules.
    let roo_dir = found.iter().any(|(_, f, _)| *f == RuleFormat::Roo);
    if !roo_dir && project.join(".roorules").is_file() {
        found.push((
            project.join(".roorules"),
            RuleFormat::Roo,
            RuleScope::Project,
        ));
    }
    for path in nested(project) {
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default();
        let format = NESTED
            .iter()
            .find(|(n, _)| *n == name)
            .map_or(RuleFormat::Agents, |(_, f)| *f);
        found.push((path, format, RuleScope::Folder));
    }

    let mut seen: Vec<(String, String)> = Vec::new();
    let mut rules = Vec::new();
    let base_norm = normalize(base);
    for (path, format, scope) in found {
        if scope != RuleScope::Global && !inside(project, &path) {
            continue;
        }
        let Ok(bytes) = fs::read(&path) else { continue };
        let raw = String::from_utf8_lossy(&bytes).replace("\r\n", "\n");
        let raw = raw.trim_start_matches('\u{feff}');
        let (front, body) = frontmatter(raw);
        let body = strip_block(body);
        let display = display(project, home, &path);
        let rel_dir = path
            .parent()
            .and_then(|p| p.strip_prefix(project).ok())
            .map(|p| p.to_string_lossy().replace('\\', "/"))
            .unwrap_or_default();
        let (activation, globs, description) = activation(format, scope, &front, &rel_dir);
        let mut text = body.trim().to_string();
        if text.chars().count() > MAX_CHARS {
            text = text.chars().take(MAX_CHARS).collect::<String>()
                + "\n\n[The rest of this file was cut.]";
        }
        let norm = normalize(&text);
        let only_imports = !text.is_empty()
            && text
                .lines()
                .filter(|l| !l.trim().is_empty())
                .all(|l| l.trim().starts_with('@') && !l.trim().contains(' '));
        let skipped = if text.is_empty() {
            Some(if body.len() < raw.len() && raw.contains(BLOCK_START) {
                "card".to_string()
            } else {
                "empty".to_string()
            })
        } else if only_imports {
            Some("imports".to_string())
        } else if let Some((_, other)) = seen.iter().find(|(n, _)| *n == norm) {
            Some(format!("duplicate:{other}"))
        } else if scope == RuleScope::Global && base_norm.contains(&norm) {
            Some("imported".to_string())
        } else {
            None
        };
        let path_text = path.display().to_string();
        let enabled = !off.contains(&path_text);
        if skipped.is_none() && enabled {
            seen.push((norm, display.clone()));
        }
        rules.push(Rule {
            file: RuleFile {
                tokens: crate::prompt::estimate_tokens(&text),
                preview: text.chars().take(280).collect(),
                path: path_text,
                display,
                format,
                scope,
                activation,
                globs,
                description,
                enabled,
                skipped,
            },
            text,
        });
    }
    rules
}

/// Files of a rules folder. Links are not followed, so a folder cannot lead the search out
/// of the project or round in a circle.
fn collect(dir: &Path, ending: &str, deep: bool, out: &mut Vec<PathBuf>) {
    walk(dir, ending, if deep { 8 } else { 0 }, out);
}

fn walk(dir: &Path, ending: &str, depth: usize, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        let path = entry.path();
        if kind.is_dir() {
            if depth > 0 {
                walk(&path, ending, depth - 1, out);
            }
        } else if kind.is_file() && (ending.is_empty() || path.to_string_lossy().ends_with(ending))
        {
            out.push(path);
        }
    }
}

/// A project's rule file must really be in the project: a link to a file elsewhere is not
/// read, so a cloned repository cannot send other files of the computer to the model.
fn inside(root: &Path, path: &Path) -> bool {
    match (fs::canonicalize(root), fs::canonicalize(path)) {
        (Ok(root), Ok(path)) => path.starts_with(root),
        _ => false,
    }
}

/// AGENTS.md, CLAUDE.md and GEMINI.md below the project folder, as Git would see them.
fn nested(project: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let walker = ignore::WalkBuilder::new(project)
        .max_depth(Some(MAX_DEPTH))
        .hidden(true)
        .require_git(false)
        // Folders of dependencies and builds, also where no .gitignore names them.
        .filter_entry(|e| {
            let name = e.file_name().to_string_lossy();
            !matches!(
                name.as_ref(),
                "node_modules" | "target" | "vendor" | "dist" | "build"
            )
        })
        .build();
    for entry in walker.flatten() {
        let path = entry.path();
        if entry.depth() < 2 || !entry.file_type().is_some_and(|t| t.is_file()) {
            continue;
        }
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default();
        if NESTED.iter().any(|(n, _)| *n == name) {
            out.push(path.to_path_buf());
        }
    }
    out.sort();
    out
}

fn display(project: &Path, home: Option<&Path>, path: &Path) -> String {
    if let Ok(rel) = path.strip_prefix(project) {
        return rel.to_string_lossy().replace('\\', "/");
    }
    if let Some(rel) = home.and_then(|h| path.strip_prefix(h).ok()) {
        return format!("~/{}", rel.to_string_lossy().replace('\\', "/"));
    }
    path.display().to_string()
}

fn normalize(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The text without the block Henia wrote, CRLF already gone.
pub fn strip_block(text: &str) -> String {
    match (text.find(BLOCK_START), text.find(BLOCK_END)) {
        (Some(start), Some(end)) if end > start => {
            format!("{}{}", &text[..start], &text[end + BLOCK_END.len()..])
        }
        _ => text.to_string(),
    }
}

/// A YAML front matter of simple keys, the rest of the text after it.
#[derive(Debug, Default, PartialEq)]
pub struct Front {
    pub keys: Vec<(String, Vec<String>)>,
}

impl Front {
    pub fn get(&self, key: &str) -> Option<&[String]> {
        self.keys
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(key))
            .map(|(_, v)| v.as_slice())
    }

    fn first(&self, key: &str) -> Option<String> {
        self.get(key)?.first().cloned().filter(|v| !v.is_empty())
    }

    /// A value split at commas: Cursor's and Copilot's glob lists.
    fn list(&self, key: &str) -> Option<Vec<String>> {
        self.get(key).map(|values| {
            values
                .iter()
                .flat_map(|v| v.split(','))
                .map(|v| v.trim().trim_matches(['"', '\'']).to_string())
                .filter(|v| !v.is_empty())
                .collect()
        })
    }
}

pub fn frontmatter(text: &str) -> (Front, &str) {
    let Some(rest) = text.strip_prefix("---\n") else {
        return (Front::default(), text);
    };
    let Some(end) = rest.find("\n---") else {
        return (Front::default(), text);
    };
    let head = &rest[..end];
    let body = rest[end + 4..]
        .split_once('\n')
        .map_or("", |(_, body)| body);
    let mut front = Front::default();
    for line in head.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if let Some(item) = trimmed.strip_prefix("- ") {
            if let Some((_, values)) = front.keys.last_mut() {
                values.push(unquote(item));
            }
            continue;
        }
        let Some((key, value)) = trimmed.split_once(':') else {
            continue;
        };
        let value = value.trim();
        let values = if let Some(inner) = value.strip_prefix('[').and_then(|v| v.strip_suffix(']'))
        {
            inner
                .split(',')
                .map(unquote)
                .filter(|v| !v.is_empty())
                .collect()
        } else if value.is_empty() {
            Vec::new()
        } else {
            vec![unquote(value)]
        };
        front.keys.push((key.trim().to_string(), values));
    }
    (front, body)
}

fn unquote(value: &str) -> String {
    value.trim().trim_matches(['"', '\'']).to_string()
}

/// When the rule applies, by each tool's own keys.
fn activation(
    format: RuleFormat,
    scope: RuleScope,
    front: &Front,
    rel_dir: &str,
) -> (RuleActivation, Vec<String>, Option<String>) {
    use RuleActivation::*;
    let description = front.first("description");
    if scope == RuleScope::Folder {
        return (Glob, vec![format!("{rel_dir}/**")], description);
    }
    match format {
        // alwaysApply wins, then globs, then a description; nothing at all is manual.
        RuleFormat::Cursor => {
            let always = front.first("alwaysApply").is_some_and(|v| v == "true");
            let globs = front.list("globs").unwrap_or_default();
            if always {
                (Always, Vec::new(), description)
            } else if !globs.is_empty() {
                (Glob, globs, description)
            } else if description.is_some() {
                (OnRequest, Vec::new(), description)
            } else {
                (Manual, Vec::new(), description)
            }
        }
        // applyTo is required to apply by itself; `**` is every file.
        RuleFormat::CopilotPath => match front.list("applyTo") {
            Some(globs) if globs.iter().any(|g| g == "**" || g == "**/*") => {
                (Always, Vec::new(), description)
            }
            Some(globs) if !globs.is_empty() => (Glob, globs, description),
            _ => (Manual, Vec::new(), description),
        },
        RuleFormat::Windsurf => {
            let globs = front.list("globs").unwrap_or_default();
            match front.first("trigger").as_deref() {
                Some("glob") if !globs.is_empty() => (Glob, globs, description),
                Some("model_decision") | Some("agent") => (OnRequest, Vec::new(), description),
                Some("manual") => (Manual, Vec::new(), description),
                _ => (Always, Vec::new(), description),
            }
        }
        // `paths` makes a rule conditional, an empty list turns it off.
        RuleFormat::Cline | RuleFormat::Claude => match front.list("paths") {
            Some(globs) if globs.is_empty() => (Manual, Vec::new(), description),
            Some(globs) => (Glob, globs, description),
            None => (Always, Vec::new(), description),
        },
        // `.roo/rules-<mode>/` belongs to a mode of Roo; Henia has no such modes.
        RuleFormat::Roo if rel_dir.starts_with(".roo/rules-") => (Manual, Vec::new(), description),
        _ => (Always, Vec::new(), description),
    }
}

/// The "Project instructions" block: every rule that always applies, then a list of the
/// conditional ones. `None` when there is nothing to say.
pub fn block(rules: &[Rule]) -> Option<PromptBlock> {
    let always: Vec<&Rule> = rules
        .iter()
        .filter(|r| r.used() && r.file.activation == RuleActivation::Always)
        .collect();
    let conditional: Vec<&Rule> = rules
        .iter()
        .filter(|r| {
            r.used()
                && matches!(
                    r.file.activation,
                    RuleActivation::Glob | RuleActivation::OnRequest
                )
        })
        .collect();
    if always.is_empty() && conditional.is_empty() {
        return None;
    }
    let mut parts = Vec::new();
    for rule in &always {
        parts.push(format!(
            "# Project instructions ({})\n\n{}",
            rule.file.display, rule.text
        ));
    }
    if !conditional.is_empty() {
        let mut lines = vec![
            "# Rules for parts of the project".to_string(),
            String::new(),
            "Rules for files are attached to the first read or edit of a matching file. Read a rule by its path when its description fits the task.".to_string(),
            String::new(),
        ];
        for rule in &conditional {
            let when = match rule.file.activation {
                RuleActivation::Glob => format!("files {}", rule.file.globs.join(", ")),
                _ => rule.file.description.clone().unwrap_or_default(),
            };
            lines.push(format!("- {}: {when}", rule.file.display));
        }
        parts.push(lines.join("\n"));
    }
    let source = always.first().map(|r| r.file.path.clone());
    Some(PromptBlock {
        id: "project".into(),
        title: "Project instructions".into(),
        source,
        text: parts.join("\n\n"),
    })
}

/// The glob rules a path (relative to the project) matches that were not attached yet.
/// Their paths are added to `seen`.
pub fn matching<'a>(rules: &'a [Rule], rel: &str, seen: &mut HashSet<String>) -> Vec<&'a Rule> {
    let rel = rel.replace('\\', "/");
    rules
        .iter()
        .filter(|r| r.used() && r.file.activation == RuleActivation::Glob)
        .filter(|r| globs(&r.file.globs).is_some_and(|set| set.is_match(&rel)))
        .filter(|r| seen.insert(r.file.path.clone()))
        .collect()
}

/// Globs as the tools write them: `*` stays within one folder and `**` crosses folders, so
/// `*.py` is a file of the project folder and `**/*.py` one anywhere (as Copilot's docs say).
pub fn globs(patterns: &[String]) -> Option<GlobSet> {
    let mut builder = GlobSetBuilder::new();
    let mut any = false;
    for pattern in patterns {
        let pattern = pattern.trim().trim_start_matches("./");
        let pattern = if pattern.ends_with('/') {
            format!("{pattern}**")
        } else {
            pattern.to_string()
        };
        if let Ok(glob) = GlobBuilder::new(&pattern).literal_separator(true).build() {
            builder.add(glob);
            any = true;
        }
    }
    any.then(|| builder.build().ok()).flatten()
}

pub fn sha256(text: &str) -> String {
    Sha256::digest(text.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(root: &Path, rel: &str, text: &str) {
        let path = root.join(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    fn find<'a>(rules: &'a [Rule], display: &str) -> &'a Rule {
        rules
            .iter()
            .find(|r| r.file.display == display)
            .unwrap_or_else(|| panic!("{display} not found"))
    }

    #[test]
    fn reads_every_format() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path();
        write(p, "AGENTS.md", "agents text");
        write(p, "CLAUDE.md", "claude text");
        write(p, "GEMINI.md", "gemini text");
        write(p, ".cursorrules", "cursor legacy");
        write(
            p,
            ".cursor/rules/always.mdc",
            "---\ndescription: x\nglobs:\nalwaysApply: true\n---\nalways cursor",
        );
        write(
            p,
            ".cursor/rules/ts.mdc",
            "---\nglobs: src/**/*.ts, *.tsx\nalwaysApply: false\n---\nts cursor",
        );
        write(
            p,
            ".cursor/rules/db.mdc",
            "---\ndescription: Database migrations\n---\ndb cursor",
        );
        write(p, ".cursor/rules/manual.mdc", "manual cursor");
        write(p, ".cursor/rules/notes.md", "plain md is ignored by Cursor");
        write(p, ".github/copilot-instructions.md", "copilot text");
        write(
            p,
            ".github/instructions/py.instructions.md",
            "---\napplyTo: \"**/*.py\"\n---\npy copilot",
        );
        write(
            p,
            ".github/instructions/all.instructions.md",
            "---\napplyTo: \"**\"\n---\nall copilot",
        );
        write(p, ".windsurfrules", "windsurf legacy");
        write(
            p,
            ".windsurf/rules/glob.md",
            "---\ntrigger: glob\nglobs: \"**/*.test.ts\"\n---\nwindsurf glob",
        );
        write(
            p,
            ".windsurf/rules/model.md",
            "---\ntrigger: model_decision\ndescription: When writing docs\n---\nwindsurf model",
        );
        write(
            p,
            ".windsurf/rules/manual.md",
            "---\ntrigger: manual\n---\nwindsurf manual",
        );
        write(p, ".clinerules/01-style.md", "cline style");
        write(
            p,
            ".clinerules/02-api.md",
            "---\npaths:\n  - \"api/**\"\n---\ncline api",
        );
        write(p, ".roo/rules/a.md", "roo a");
        write(p, ".roo/rules-code/b.md", "roo code mode");
        write(
            p,
            ".roorules",
            "roo legacy, not read while .roo/rules has files",
        );
        write(p, "CONVENTIONS.md", "aider conventions");
        write(p, ".junie/guidelines.md", "junie guidelines");
        write(p, ".junie/AGENTS.md", "junie agents");
        write(p, ".claude/CLAUDE.md", "claude folder");
        write(p, "CLAUDE.local.md", "claude local");
        let api = "---\npaths:\n  - \"src/api/**/*.ts\"\n---\nclaude api rule";
        write(p, ".claude/rules/api.md", api);
        write(p, ".claude/rules/all.md", "claude rule for all");
        write(p, ".windsurf/global_rules.md", "windsurf global");
        write(p, ".devin/global_rules.md", "devin global");
        let devin = "---\ntrigger: glob\nglobs: \"**/*.test.ts\"\n---\ndevin tests";
        write(p, ".devin/rules/tests.md", devin);
        write(
            p,
            ".cline/rules/db.md",
            "---\npaths: [\"db/**\"]\n---\ncline db",
        );
        write(
            p,
            ".cline/rules/never.md",
            "---\npaths: []\n---\ncline never",
        );
        write(p, "web/AGENTS.md", "web nested");
        write(p, "node_modules/pkg/AGENTS.md", "ignored by git");
        write(p, ".gitignore", "node_modules/\n");

        let rules = discover(p, None, "", &[]);
        let act = |d: &str| find(&rules, d).file.activation;
        use RuleActivation::*;
        assert_eq!(act("AGENTS.md"), Always);
        assert_eq!(find(&rules, "CLAUDE.md").file.format, RuleFormat::Claude);
        assert_eq!(act("GEMINI.md"), Always);
        assert_eq!(
            find(&rules, ".cursorrules").file.format,
            RuleFormat::CursorLegacy
        );
        assert_eq!(act(".cursor/rules/always.mdc"), Always);
        assert_eq!(act(".cursor/rules/ts.mdc"), Glob);
        assert_eq!(
            find(&rules, ".cursor/rules/ts.mdc").file.globs,
            ["src/**/*.ts", "*.tsx"]
        );
        assert_eq!(act(".cursor/rules/db.mdc"), OnRequest);
        assert_eq!(act(".cursor/rules/manual.mdc"), Manual);
        assert!(!rules.iter().any(|r| r.file.display.ends_with("notes.md")));
        assert_eq!(act(".github/copilot-instructions.md"), Always);
        assert_eq!(act(".github/instructions/py.instructions.md"), Glob);
        assert_eq!(act(".github/instructions/all.instructions.md"), Always);
        assert_eq!(act(".windsurfrules"), Always);
        assert_eq!(act(".windsurf/rules/glob.md"), Glob);
        assert_eq!(act(".windsurf/rules/model.md"), OnRequest);
        assert_eq!(
            find(&rules, ".windsurf/rules/model.md")
                .file
                .description
                .as_deref(),
            Some("When writing docs")
        );
        assert_eq!(act(".windsurf/rules/manual.md"), Manual);
        assert_eq!(act(".clinerules/01-style.md"), Always);
        assert_eq!(act(".clinerules/02-api.md"), Glob);
        assert_eq!(find(&rules, ".clinerules/02-api.md").file.globs, ["api/**"]);
        assert_eq!(act(".roo/rules/a.md"), Always);
        assert_eq!(act(".roo/rules-code/b.md"), Manual);
        assert!(!rules.iter().any(|r| r.file.display == ".roorules"));
        assert_eq!(act("CONVENTIONS.md"), Always);
        assert_eq!(
            find(&rules, ".junie/AGENTS.md").file.format,
            RuleFormat::Junie
        );
        assert_eq!(act(".junie/AGENTS.md"), Always);
        assert_eq!(act(".claude/CLAUDE.md"), Always);
        assert_eq!(act("CLAUDE.local.md"), Always);
        assert_eq!(act(".claude/rules/api.md"), Glob);
        assert_eq!(
            find(&rules, ".claude/rules/api.md").file.globs,
            ["src/api/**/*.ts"]
        );
        assert_eq!(act(".claude/rules/all.md"), Always);
        assert_eq!(
            find(&rules, ".windsurf/global_rules.md").file.format,
            RuleFormat::Windsurf
        );
        assert_eq!(act(".devin/global_rules.md"), Always);
        assert_eq!(act(".devin/rules/tests.md"), Glob);
        assert_eq!(find(&rules, ".cline/rules/db.md").file.globs, ["db/**"]);
        assert_eq!(act(".cline/rules/never.md"), Manual);
        assert_eq!(
            find(&rules, ".junie/guidelines.md").file.format,
            RuleFormat::Junie
        );
        let nested = find(&rules, "web/AGENTS.md");
        assert_eq!(
            (nested.file.scope, nested.file.activation),
            (RuleScope::Folder, Glob)
        );
        assert_eq!(nested.file.globs, ["web/**"]);
        assert!(!rules
            .iter()
            .any(|r| r.file.display.contains("node_modules")));

        // The prompt: always rules in full, conditional ones listed, manual ones not at all.
        let block = block(&rules).unwrap();
        assert!(block
            .text
            .contains("# Project instructions (AGENTS.md)\n\nagents text"));
        assert!(block.text.contains("always cursor") && block.text.contains("aider conventions"));
        assert!(!block.text.contains("ts cursor") && !block.text.contains("manual cursor"));
        assert!(block
            .text
            .contains("- .cursor/rules/ts.mdc: files src/**/*.ts, *.tsx"));
        assert!(block
            .text
            .contains("- .cursor/rules/db.mdc: Database migrations"));
        assert!(!block.text.contains("windsurf manual") && !block.text.contains("roo code mode"));
    }

    #[test]
    fn roorules_is_read_without_the_folder() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), ".roorules", "roo legacy");
        write(dir.path(), ".clinerules", "cline as one file");
        let rules = discover(dir.path(), None, "", &[]);
        assert_eq!(
            find(&rules, ".roorules").file.activation,
            RuleActivation::Always
        );
        assert_eq!(find(&rules, ".clinerules").file.format, RuleFormat::Cline);
    }

    #[test]
    fn repeats_imports_cards_and_imported_globals_are_not_sent_twice() {
        let dir = tempfile::tempdir().unwrap();
        let home = tempfile::tempdir().unwrap();
        let p = dir.path();
        write(p, "AGENTS.md", "Use tabs.\r\n\r\nRun cargo test.");
        write(p, "CLAUDE.md", "Use tabs.\n\nRun   cargo test.\n");
        write(p, "GEMINI.md", "@AGENTS.md\n");
        write(
            p,
            ".cursor/rules/henia.mdc",
            &format!("---\nalwaysApply: true\n---\n{BLOCK_START}\ncard\n{BLOCK_END}\n"),
        );
        write(
            p,
            ".github/copilot-instructions.md",
            &format!("Own line.\n{BLOCK_START}\ncard\n{BLOCK_END}\n"),
        );
        write(home.path(), ".claude/CLAUDE.md", "Answer briefly.");
        write(home.path(), ".codex/AGENTS.md", "Global codex rule.");
        write(home.path(), ".gemini/GEMINI.md", "Global gemini rule.");
        let base = "BASE\n\n# Instructions imported from claude (CLAUDE.md)\n\nAnswer briefly.";

        let rules = discover(p, Some(home.path()), base, &[]);
        assert_eq!(
            find(&rules, "CLAUDE.md").file.skipped.as_deref(),
            Some("duplicate:AGENTS.md")
        );
        assert_eq!(
            find(&rules, "GEMINI.md").file.skipped.as_deref(),
            Some("imports")
        );
        assert_eq!(
            find(&rules, ".cursor/rules/henia.mdc")
                .file
                .skipped
                .as_deref(),
            Some("card")
        );
        let copilot = find(&rules, ".github/copilot-instructions.md");
        assert_eq!((copilot.text.as_str(), copilot.used()), ("Own line.", true));
        let claude = find(&rules, "~/.claude/CLAUDE.md");
        assert_eq!(
            (claude.file.scope, claude.file.skipped.as_deref()),
            (RuleScope::Global, Some("imported"))
        );
        assert!(find(&rules, "~/.codex/AGENTS.md").used());
        let gemini = find(&rules, "~/.gemini/GEMINI.md");
        assert!(gemini.used() && gemini.file.format == RuleFormat::Gemini);

        let text = block(&rules).unwrap().text;
        assert_eq!(text.matches("Use tabs.").count(), 1);
        assert!(!text.contains("card") && !text.contains("Answer briefly"));
        assert!(text.contains("Global codex rule."));
    }

    #[test]
    fn a_file_turned_off_is_listed_but_not_sent() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "AGENTS.md", "primary");
        write(dir.path(), "CLAUDE.md", "secondary");
        let off = vec![dir.path().join("AGENTS.md").display().to_string()];
        let rules = discover(dir.path(), None, "", &off);
        assert!(!find(&rules, "AGENTS.md").file.enabled);
        let text = block(&rules).unwrap().text;
        assert!(text.contains("secondary") && !text.contains("primary"));
    }

    #[test]
    fn a_global_file_turned_off_stays_off_in_every_project() {
        let db = tempfile::tempdir().unwrap();
        let store = Store::open(&db.path().join("h.db")).unwrap();
        let home = tempfile::tempdir().unwrap();
        write(home.path(), ".codex/AGENTS.md", "Global.");
        let (one, two) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let global = home
            .path()
            .join(".codex")
            .join("AGENTS.md")
            .display()
            .to_string();
        let p1 = one.path().display().to_string();
        set_enabled(&store, &p1, &global, false).unwrap();
        for project in [one.path(), two.path()] {
            let off = disabled(&store, &project.display().to_string());
            let rules = discover(project, Some(home.path()), "", &off);
            assert!(!find(&rules, "~/.codex/AGENTS.md").file.enabled);
        }
        write(one.path(), "AGENTS.md", "Local.");
        let local = one.path().join("AGENTS.md").display().to_string();
        set_enabled(&store, &p1, &local, false).unwrap();
        assert!(
            disabled(&store, &two.path().display().to_string()).len() == 1,
            "only the global one"
        );
    }

    #[test]
    fn glob_rules_attach_once_per_matching_file() {
        let dir = tempfile::tempdir().unwrap();
        write(
            dir.path(),
            ".cursor/rules/ts.mdc",
            "---\nglobs: src/**/*.ts\n---\nts rule",
        );
        write(dir.path(), "web/CLAUDE.md", "web rule");
        let rules = discover(dir.path(), None, "", &[]);
        let mut seen = HashSet::new();
        assert!(matching(&rules, "README.md", &mut seen).is_empty());
        let hit = matching(&rules, "src\\a\\b.ts", &mut seen);
        assert_eq!(hit.len(), 1);
        assert_eq!(hit[0].text, "ts rule");
        assert!(
            matching(&rules, "src/c.ts", &mut seen).is_empty(),
            "once only"
        );
        assert_eq!(
            matching(&rules, "web/index.html", &mut seen)[0].text,
            "web rule"
        );
    }

    #[test]
    fn frontmatter_forms() {
        let (front, body) =
            frontmatter("---\na: 1\nb: [x, 'y']\nc:\n  - p\n  - \"q\"\n---\nbody\n");
        assert_eq!(body, "body\n");
        assert_eq!(front.get("a").unwrap(), ["1"]);
        assert_eq!(front.get("b").unwrap(), ["x", "y"]);
        assert_eq!(front.get("c").unwrap(), ["p", "q"]);
        let (front, body) = frontmatter("no front matter");
        assert_eq!((front, body), (Front::default(), "no front matter"));
    }
}
