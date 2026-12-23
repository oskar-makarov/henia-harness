//! What backs the result of a turn that changed files: the files and lines, the checks
//! Henia or the tool log saw with their exit codes, the screenshots, and what was not
//! verified. The agent's words are no part of it.
//!
//! A check holds for the files as they were when it ran. `Tree` is that state: the commit
//! and a hash of every file that differs from it. A check whose state is no longer the
//! project's is out of date, within the turn and after it. Committing the same files
//! changes nothing.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::time::Duration;

use henia_protocol::{
    EvidenceCheck, EvidenceFile, EvidenceFileStatus, EvidenceGap, EvidenceGapKind, EvidenceKind,
    EvidenceOutcome, EvidenceResult, TaskEvidence,
};
use regex::Regex;
use rusqlite::params;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use similar::{Algorithm, ChangeTag, TextDiff};

use crate::store::Store;
use crate::{lock, safe_git};

pub(crate) const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS evidence (
    id TEXT PRIMARY KEY, session_id TEXT NOT NULL, at INTEGER NOT NULL, outcome TEXT NOT NULL,
    body TEXT NOT NULL, tree TEXT NOT NULL);
CREATE INDEX IF NOT EXISTS evidence_session ON evidence (session_id, at);
";

/// Files listed in one record, at most.
pub(crate) const MAX_FILES: usize = 200;
/// Records of a session looked at again at once.
const MAX_LIVE: usize = 30;
const MAX_REQUEST: usize = 600;
const MAX_NAME: usize = 240;
/// The text of a file dirty before the turn is kept up to this size, for its lines.
const MAX_TEXT: u64 = 256_000;
const MAX_TEXTS: u64 = 8_000_000;
/// Files past either are told apart by size and time instead of their content.
const MAX_HASHED: u64 = 5_000_000;
const MAX_HASHED_FILES: usize = 1000;
/// A state of more files is kept as one hash.
const MAX_TREE: usize = 2000;
/// The tree of a repository without a commit.
const EMPTY_TREE: &str = "4b825dc642cb6eb9a060e54bf8d69288fbee4904";
/// A check may bring these up to date itself.
const LOCK_FILES: [&str; 8] = [
    "Cargo.lock",
    "package-lock.json",
    "pnpm-lock.yaml",
    "yarn.lock",
    "bun.lock",
    "go.sum",
    "poetry.lock",
    "uv.lock",
];

fn hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// `-` for a file that is not there.
fn hash(path: &Path, by_stat: bool) -> String {
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return "-".into();
    };
    if by_stat || meta.len() > MAX_HASHED || !meta.is_file() {
        let time = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map_or(0, |d| d.as_millis());
        return format!(
            "stat:{}:{time}",
            if meta.is_file() { meta.len() } else { 0 }
        );
    }
    std::fs::read(path).map_or_else(|_| "-".into(), |bytes| hex(&bytes))
}

/// Henia's own files say nothing about the project's state.
fn counts(path: &str) -> bool {
    !path.starts_with(".henia/")
}

fn split_z(text: &str) -> Vec<String> {
    text.split('\0')
        .filter(|p| !p.is_empty())
        .map(str::to_string)
        .collect()
}

/// Tracked files that differ from the commit, relative to the project.
fn differing(root: &Path, commit: &str) -> Option<Vec<String>> {
    safe_git::query(
        root,
        &[
            "diff",
            "--name-only",
            "--no-renames",
            "--relative",
            "--no-ext-diff",
            "--no-textconv",
            "--ignore-submodules=all",
            "-z",
            commit,
            "--",
            ".",
        ],
    )
    .map(|t| split_z(&t))
}

pub(crate) fn untracked(root: &Path) -> Option<Vec<String>> {
    safe_git::query(root, &["ls-files", "--others", "--exclude-standard", "-z"])
        .map(|t| split_z(&t))
}

fn in_git(root: &Path) -> bool {
    safe_git::read(root, &["rev-parse", "--is-inside-work-tree"])
        .is_some_and(|t| t.trim() == "true")
}

pub(crate) fn branch(root: &Path) -> Option<String> {
    safe_git::read(root, &["symbolic-ref", "--short", "-q", "HEAD"])
        .map(|t| t.trim().to_string())
        .filter(|t| !t.is_empty())
}

/// The state of a project: the commit and the hash of each file that differs from it.
/// Outside git, the files the agent changed with tools.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct Tree {
    #[serde(default)]
    git: bool,
    /// The commit; `None` in a repository without one.
    #[serde(default)]
    pub head: Option<String>,
    #[serde(default)]
    files: BTreeMap<String, String>,
    /// The commit the turn began on, for the diff of its change. No part of the state.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base: Option<String>,
    /// Instead of `files`, when there are too many to keep.
    #[serde(default)]
    digest: Option<String>,
    #[serde(skip)]
    untracked: BTreeSet<String>,
}

/// Reads of one look at the project: many states are compared with it.
#[derive(Default)]
struct Look {
    hashes: HashMap<String, String>,
    differing: HashMap<String, Option<Vec<String>>>,
    untracked: Option<Vec<String>>,
}

impl Look {
    fn hash(&mut self, root: &Path, path: &str, by_stat: bool) -> String {
        let key = format!("{by_stat}|{path}");
        self.hashes
            .entry(key)
            .or_insert_with(|| hash(&root.join(path), by_stat))
            .clone()
    }
}

impl Tree {
    /// `edited` stands for the state outside git.
    pub fn read(root: &Path, edited: &BTreeSet<String>) -> Self {
        if !in_git(root) {
            return Self {
                files: edited
                    .iter()
                    .map(|p| (p.clone(), hash(&root.join(p), false)))
                    .collect(),
                ..Default::default()
            };
        }
        let head = crate::promises::head(&root.display().to_string());
        let base = head.as_deref().unwrap_or(EMPTY_TREE);
        let new: BTreeSet<String> = untracked(root).unwrap_or_default().into_iter().collect();
        let files = differing(root, base)
            .unwrap_or_default()
            .into_iter()
            .chain(new.iter().cloned())
            .enumerate()
            .map(|(i, p)| {
                let hash = hash(&root.join(&p), i >= MAX_HASHED_FILES);
                (p, hash)
            })
            .collect();
        Self {
            git: true,
            head,
            files,
            base: None,
            digest: None,
            untracked: new,
        }
    }

    pub fn in_git(&self) -> bool {
        self.git
    }

    /// Leaves a file out of what is known of this state.
    pub fn forget(&mut self, path: &str) {
        self.files.remove(path);
    }

    /// Leaves out the files changed after `at`: this look came too late to say how they were.
    pub fn forget_later(&mut self, root: &Path, at: u64) {
        self.files.retain(|path, _| {
            let changed = std::fs::metadata(root.join(path)).and_then(|m| m.modified());
            let changed = changed
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok());
            changed.is_none_or(|t| t.as_millis() as u64 <= at)
        });
    }

    fn digest(&self) -> String {
        let mut text = self.head.clone().unwrap_or_default();
        for (path, hash) in self.files.iter().filter(|(path, _)| counts(path)) {
            text.push_str(&format!("\0{path}\0{hash}"));
        }
        hex(text.as_bytes())
    }

    /// As it is stored: a very long list as one hash.
    pub fn compact(mut self) -> Self {
        if self.files.len() > MAX_TREE {
            self.digest = Some(self.digest());
            self.files.clear();
        }
        self
    }

    /// The state a check that ran between the two holds for: the one it started with, and
    /// what it wrote itself (reports, caches, an updated lock file) as it left them. A
    /// file the agent `edited` is never taken for one of those.
    pub fn after_check(mut self, after: &Tree, edited: &BTreeSet<String>) -> Self {
        for (path, hash) in &after.files {
            let name = path.rsplit('/').next().unwrap_or(path);
            let made = after.untracked.contains(path) && !edited.contains(path);
            if made || LOCK_FILES.contains(&name) {
                self.files.insert(path.clone(), hash.clone());
            }
        }
        self
    }

    /// Whether the project is no longer in this state.
    fn moved(&self, root: &Path, look: &mut Look) -> bool {
        if let Some(digest) = &self.digest {
            return Tree::read(root, &BTreeSet::new()).digest() != *digest;
        }
        let mut paths: BTreeSet<String> = self.files.keys().cloned().collect();
        if self.git {
            let base = self.head.as_deref().unwrap_or(EMPTY_TREE);
            let differing = look
                .differing
                .entry(base.to_string())
                .or_insert_with(|| differing(root, base))
                .clone();
            // The commit is gone, or the project is no repository any more: what the
            // check held for cannot be found, so it holds no longer.
            let Some(differing) = differing else {
                return true;
            };
            if look.untracked.is_none() {
                look.untracked = Some(untracked(root).unwrap_or_default());
            }
            paths.extend(differing);
            paths.extend(look.untracked.iter().flatten().cloned());
        }
        paths.into_iter().filter(|p| counts(p)).any(|path| {
            let kept = self.files.get(&path);
            let by_stat = kept.is_some_and(|h| h.starts_with("stat:"));
            kept != Some(&look.hash(root, &path, by_stat))
        })
    }
}

/// Which of these states the project is no longer in.
pub(crate) fn moved(root: &Path, trees: &[&Tree]) -> Vec<bool> {
    let mut look = Look::default();
    trees.iter().map(|t| t.moved(root, &mut look)).collect()
}

// ---------------------------------------------------------------------------------------
// What the turn changed

/// The project when the turn began.
#[derive(Debug, Clone, Default)]
pub(crate) struct Start {
    tree: Tree,
    /// The text of the files that were changed already; `None` where it is not kept.
    texts: HashMap<String, Option<Vec<u8>>>,
}

pub(crate) fn start(root: &Path) -> Start {
    let tree = Tree::read(root, &BTreeSet::new());
    let mut left = MAX_TEXTS;
    let texts = tree
        .files
        .keys()
        .map(|p| {
            let path = root.join(p);
            let size = std::fs::metadata(&path).map_or(0, |m| m.len());
            let text = (size <= MAX_TEXT && size <= left)
                .then(|| std::fs::read(&path).ok())
                .flatten();
            left -= text.as_ref().map_or(0, |t| t.len() as u64);
            (p.clone(), text)
        })
        .collect();
    Start { tree, texts }
}

/// A file as it was before the agent changed it with a tool.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Before {
    Absent,
    Text(Vec<u8>),
    Unknown,
}

pub(crate) fn before(path: &Path) -> Before {
    match std::fs::metadata(path) {
        Err(_) => Before::Absent,
        Ok(m) if m.is_file() && m.len() <= MAX_TEXT => {
            std::fs::read(path).map_or(Before::Unknown, Before::Text)
        }
        Ok(_) => Before::Unknown,
    }
}

fn lines(old: &[u8], new: &[u8]) -> Option<(u32, u32)> {
    if old.contains(&0) || new.contains(&0) || new.len() as u64 > MAX_TEXT {
        return None;
    }
    let (old, new) = (String::from_utf8_lossy(old), String::from_utf8_lossy(new));
    let (mut added, mut removed) = (0u32, 0u32);
    let diff = TextDiff::configure()
        .algorithm(Algorithm::Myers)
        .timeout(Duration::from_millis(300))
        .diff_lines(old.as_ref(), new.as_ref());
    for change in diff.iter_all_changes() {
        match change.tag() {
            ChangeTag::Insert => added += 1,
            ChangeTag::Delete => removed += 1,
            ChangeTag::Equal => {}
        }
    }
    Some((added, removed))
}

fn file_of(root: &Path, path: &str, before: Before) -> Option<EvidenceFile> {
    let full = root.join(path);
    let there = std::fs::symlink_metadata(&full).is_ok();
    let status = match (&before, there) {
        (Before::Absent, false) => return None,
        (Before::Absent, true) => EvidenceFileStatus::Added,
        (_, false) => EvidenceFileStatus::Deleted,
        (_, true) => EvidenceFileStatus::Modified,
    };
    let old = match before {
        Before::Absent => Some(Vec::new()),
        Before::Text(text) => Some(text),
        Before::Unknown => None,
    };
    let new = if !there {
        Some(Vec::new())
    } else if std::fs::metadata(&full).is_ok_and(|m| m.is_file() && m.len() <= MAX_TEXT) {
        std::fs::read(&full).ok()
    } else {
        None
    };
    if old.is_some() && old == new && status == EvidenceFileStatus::Modified {
        return None;
    }
    let counted = old.zip(new).and_then(|(old, new)| lines(&old, &new));
    Some(EvidenceFile {
        path: path.to_string(),
        status,
        added: counted.map(|c| c.0),
        removed: counted.map(|c| c.1),
    })
}

/// Lines and status of the tracked files that differ from the commit.
fn against(root: &Path, commit: &str) -> HashMap<String, EvidenceFile> {
    let common = [
        "--no-renames",
        "--relative",
        "--no-ext-diff",
        "--no-textconv",
        "--ignore-submodules=all",
        "-z",
        commit,
        "--",
        ".",
    ];
    let query = |what: &str| {
        safe_git::query(root, &[&["diff", what][..], &common[..]].concat()).unwrap_or_default()
    };
    let mut out = HashMap::new();
    let status = split_z(&query("--name-status"));
    let mut fields = status.into_iter();
    while let (Some(letter), Some(path)) = (fields.next(), fields.next()) {
        let status = match letter.as_bytes().first() {
            Some(b'A') => EvidenceFileStatus::Added,
            Some(b'D') => EvidenceFileStatus::Deleted,
            _ => EvidenceFileStatus::Modified,
        };
        out.insert(
            path.clone(),
            EvidenceFile {
                path,
                status,
                added: None,
                removed: None,
            },
        );
    }
    // "<added>\t<removed>\t<path>", with "-" for a binary file.
    for entry in split_z(&query("--numstat")) {
        let mut fields = entry.splitn(3, '\t');
        let (added, removed) = (fields.next(), fields.next());
        if let Some(file) = fields.next().and_then(|path| out.get_mut(path)) {
            file.added = added.and_then(|n| n.parse().ok());
            file.removed = removed.and_then(|n| n.parse().ok());
        }
    }
    out
}

/// The commit the change of a turn is told against.
pub(crate) fn base_of(root: &Path, start: &Start) -> Option<String> {
    let now = crate::promises::head(&root.display().to_string());
    // Commits made on top belong to the turn. After a switch to another line of work the
    // files of that line do not: only what differs from its own commit.
    let on_top = match (&start.tree.head, &now) {
        (Some(then), Some(now)) => {
            then == now
                || safe_git::read(root, &["merge-base", "--is-ancestor", then, now]).is_some()
        }
        _ => true,
    };
    if on_top {
        start.tree.head.clone()
    } else {
        now
    }
}

/// The files that are not as they were when the turn began: changed by any tool or shell
/// command, committed since or not. `edited` holds what the agent's tools changed, with
/// the text before.
pub(crate) fn changes(
    root: &Path,
    start: &Start,
    edited: &BTreeMap<String, Before>,
) -> Vec<EvidenceFile> {
    if !start.tree.git {
        return edited
            .iter()
            .filter_map(|(p, before)| file_of(root, p, before.clone()))
            .collect();
    }
    let base = base_of(root, start);
    let base = base.as_deref().unwrap_or(EMPTY_TREE);
    let differs = against(root, base);
    let new: BTreeSet<String> = untracked(root).unwrap_or_default().into_iter().collect();
    let mut paths: BTreeSet<&String> = differs.keys().chain(&new).collect();
    paths.extend(edited.keys());
    paths.extend(start.tree.files.keys());
    paths
        .into_iter()
        .filter_map(|p| {
            if let Some(then) = start.tree.files.get(p) {
                if *then == hash(&root.join(p), then.starts_with("stat:")) {
                    return None;
                }
                let before = match start.texts.get(p) {
                    _ if then == "-" => Before::Absent,
                    Some(Some(text)) => Before::Text(text.clone()),
                    _ => Before::Unknown,
                };
                return file_of(root, p, before);
            }
            if let Some(file) = differs.get(p) {
                return Some(file.clone());
            }
            if new.contains(p) {
                return file_of(root, p, Before::Absent);
            }
            // Only a tool saw it: a file git ignores, or one put back as it was.
            match edited.get(p) {
                Some(Before::Unknown) | None => None,
                Some(before) => file_of(root, p, before.clone()),
            }
        })
        .collect()
}

// ---------------------------------------------------------------------------------------
// The result

/// A command of the project that covers the change.
pub(crate) struct Wanted {
    pub command: String,
    pub cwd: String,
}

fn same(check: &EvidenceCheck, wanted: &Wanted) -> bool {
    let flat = |s: &str| s.split_whitespace().collect::<Vec<_>>().join(" ");
    flat(&check.name) == flat(&wanted.command) && check.cwd.trim_matches('/') == wanted.cwd
}

/// The last run of each check, and how often it ran.
pub(crate) fn last_runs(checks: Vec<EvidenceCheck>) -> Vec<EvidenceCheck> {
    let mut out: Vec<EvidenceCheck> = Vec::new();
    for check in checks {
        let earlier = out
            .iter()
            .position(|c| (c.kind, &c.name, &c.cwd) == (check.kind, &check.name, &check.cwd));
        let runs = earlier.map_or(0, |i| out.remove(i).runs);
        out.push(EvidenceCheck {
            runs: runs + 1,
            ..check
        });
    }
    out
}

/// What was not verified, added to `gaps`, and the outcome. `wanted`: the checks of the
/// project that cover the change.
pub(crate) fn judge(
    checks: &[EvidenceCheck],
    wanted: &[Wanted],
    mut gaps: Vec<EvidenceGap>,
) -> (Vec<EvidenceGap>, EvidenceOutcome) {
    let command =
        |c: &&EvidenceCheck| !matches!(c.kind, EvidenceKind::Layout | EvidenceKind::Visual);
    let passed: Vec<&EvidenceCheck> = checks
        .iter()
        .filter(command)
        .filter(|c| !c.stale && c.result == EvidenceResult::Passed)
        .collect();
    let covered = !wanted.is_empty() && wanted.iter().all(|w| passed.iter().any(|c| same(c, w)));
    if covered {
        // The project's own checks passed on the final files: how other runs ended adds
        // nothing.
        gaps.retain(|g| {
            !matches!(
                g.kind,
                EvidenceGapKind::NoExitCode
                    | EvidenceGapKind::ExitHidden
                    | EvidenceGapKind::Background
            )
        });
    }
    for w in wanted {
        let told = gaps.iter().any(|g| g.name.as_deref() == Some(&w.command));
        let ran = checks.iter().any(|c| same(c, w));
        if !told && !ran {
            gaps.push(EvidenceGap {
                kind: EvidenceGapKind::NotRun,
                name: Some(w.command.clone()),
            });
        }
    }
    if checks.iter().filter(command).count() == 0 && gaps.iter().all(|g| g.name.is_none()) {
        gaps.push(EvidenceGap {
            kind: EvidenceGapKind::NoChecks,
            name: None,
        });
    }
    let tested = passed
        .iter()
        .any(|c| matches!(c.kind, EvidenceKind::Test | EvidenceKind::Command));
    if !passed.is_empty() && !tested {
        gaps.push(EvidenceGap {
            kind: EvidenceGapKind::NoTests,
            name: None,
        });
    }
    let failed = checks
        .iter()
        .any(|c| !c.stale && c.result == EvidenceResult::Failed);
    let outdated = checks.iter().filter(command).any(|c| c.stale) && !covered;
    let open = outdated
        || gaps.iter().any(|g| {
            !matches!(
                g.kind,
                EvidenceGapKind::NotSeen | EvidenceGapKind::NoGit | EvidenceGapKind::LayoutFailed
            )
        });
    let outcome = if failed {
        EvidenceOutcome::Failed
    } else if passed.is_empty() {
        if checks.iter().filter(command).any(|c| c.stale) {
            EvidenceOutcome::Stale
        } else {
            EvidenceOutcome::Unverified
        }
    } else if open {
        EvidenceOutcome::Partial
    } else {
        EvidenceOutcome::Passed
    };
    (gaps, outcome)
}

/// A short name for the state of these files.
pub(crate) fn state_of(root: &Path, commit: Option<&str>, files: &[EvidenceFile]) -> String {
    let mut text = commit.unwrap_or_default().to_string();
    for file in files {
        text.push_str(&format!(
            "\0{}\0{}",
            file.path,
            hash(&root.join(&file.path), false)
        ));
    }
    hex(text.as_bytes())[..12].to_string()
}

/// Whether any of the files differs from the commit the project is at.
pub(crate) fn uncommitted(tree: &Tree, files: &[EvidenceFile]) -> bool {
    tree.git && files.iter().any(|f| tree.files.contains_key(&f.path))
}

// ---------------------------------------------------------------------------------------
// Words that may leave the computer

/// The ways a folder is written on this computer: both slashes, and as Git Bash and WSL
/// name a Windows drive.
fn spellings(folder: &Path) -> Vec<String> {
    let plain = folder.display().to_string();
    let plain = plain.trim_end_matches(['/', '\\']);
    let forward = plain.replace('\\', "/");
    let mut out = vec![
        plain.replace('\\', "\\\\"),
        plain.to_string(),
        forward.clone(),
    ];
    if let Some((drive, rest)) = forward.split_once(":/") {
        out.push(format!("/mnt/{}/{rest}", drive.to_lowercase()));
        out.push(format!("/{}/{rest}", drive.to_lowercase()));
    }
    out.retain(|s| s.len() > 2);
    out.dedup();
    out
}

fn replace_folder(text: &str, folder: &Path, with: &str) -> String {
    let mut text = text.to_string();
    for spelling in spellings(folder) {
        let case = if cfg!(windows) { "(?i)" } else { "" };
        // The folder itself, not another whose name starts the same.
        let pattern = format!(r"{case}{}([/\\]|\b|$)", regex::escape(&spelling));
        if let Ok(re) = Regex::new(&pattern) {
            text = re.replace_all(&text, format!("{with}$1")).into_owned();
        }
    }
    text
}

/// Other absolute paths, quoted or not: only their last part stays.
fn shorten_paths(text: &str) -> String {
    static QUOTED: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"(["'])(?:[A-Za-z]:[\\/]|\\\\|/(?:home|Users|root|mnt|private|var|tmp|opt|[a-z])/)([^"'\n]*)["']"#)
            .expect("quoted path pattern")
    });
    static BARE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"(^|[\s=(<`:,])(?:[A-Za-z]:[\\/]|\\\\|/(?:home|Users|root|mnt|private|var|tmp|opt|[a-z])/)([^\s"'`;|&<>),]*)"#)
            .expect("path pattern")
    });
    let last = |path: &str| {
        let name = path
            .trim_end_matches(['/', '\\'])
            .rsplit(['/', '\\'])
            .next()
            .unwrap_or_default()
            .to_string();
        format!(".../{name}")
    };
    let text = QUOTED.replace_all(text, |c: &regex::Captures| {
        format!("{0}{1}{0}", &c[1], last(&c[2]))
    });
    BARE.replace_all(&text, |c: &regex::Captures| {
        format!("{}{}", &c[1], last(&c[2]))
    })
    .into_owned()
}

/// Known kinds of keys, wherever they stand.
pub(crate) fn hide_known_credentials(text: &str) -> String {
    static KNOWN: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"\b(?:gh[pousr]_[A-Za-z0-9]{20,}|github_pat_[A-Za-z0-9_]{20,}|glpat-[A-Za-z0-9_-]{16,}|sk-[A-Za-z0-9_-]{16,}|xox[abprs]-[A-Za-z0-9-]{10,}|AKIA[0-9A-Z]{16}|AIza[0-9A-Za-z_-]{30,}|npm_[A-Za-z0-9]{30,}|eyJ[A-Za-z0-9_-]{10,}\.[A-Za-z0-9_-]{10,}\.[A-Za-z0-9_-]{5,})",
        )
        .expect("credential pattern")
    });
    KNOWN.replace_all(text, "***").into_owned()
}

/// Values that look like credentials though the vault does not know them.
pub(crate) fn hide_credentials(text: &str) -> String {
    static NAMED: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r#"(?i)([A-Za-z0-9_-]*(?:password|passwd|secret|token|api[_-]?key|access[_-]?key|authorization)[A-Za-z0-9_-]*["']?(?:\s*[=:]\s*|\s+)(?:bearer\s+)?)("[^"\n]*"|'[^'\n]*'|[^\s"']+)"#,
        )
        .expect("named credential pattern")
    });
    let text = hide_known_credentials(text);
    NAMED
        .replace_all(&text, |c: &regex::Captures| {
            // "the token expires" is prose: a value follows `=`, `:` or a flag.
            let named = c[1].contains(['=', ':']) || c[1].starts_with('-');
            if named {
                format!("{}***", &c[1])
            } else {
                c[0].to_string()
            }
        })
        .into_owned()
}

/// The project's folder and the user's own as `.` and `~`.
pub(crate) fn without_folders(text: &str, root: &Path) -> String {
    let text = replace_folder(text, root, ".");
    match std::env::home_dir() {
        Some(home) => replace_folder(&text, &home, "~"),
        None => text,
    }
}

/// Without credentials and without this computer's folders.
pub(crate) fn clean(text: &str, root: &Path) -> String {
    shorten_paths(&without_folders(&hide_credentials(text), root))
}

fn cut(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    let part: String = text.chars().take(max).collect();
    format!("{}...", part.trim_end())
}

/// `text` comes without the values of secrets: a value cut in two is not recognised.
pub(crate) fn request_text(text: &str, root: &Path) -> String {
    cut(clean(text, root).trim(), MAX_REQUEST)
}

/// The command as it is shown and its folder relative to the project. `line` comes without
/// the values of secrets, as in `request_text`.
pub(crate) fn command_name(line: &str, cwd: &Path, root: &Path) -> (String, String) {
    let mut line = crate::evidence_command::unwrap_shell(line);
    let mut folder = cwd.to_path_buf();
    while let Some((into, rest)) = crate::evidence_command::split_cd(&line) {
        folder = crate::tools::resolve(&folder, &into).0;
        line = rest;
    }
    let line = crate::evidence_command::without_env(&line);
    let relative = match folder.strip_prefix(root) {
        Ok(rel) => rel.to_string_lossy().replace('\\', "/"),
        Err(_) => clean(&folder.display().to_string(), root),
    };
    (cut(clean(&line, root).trim(), MAX_NAME), relative)
}

// ---------------------------------------------------------------------------------------
// Storage

fn err(e: impl std::fmt::Display) -> String {
    format!("Storage error: {e}")
}

impl Store {
    pub(crate) fn save_evidence(&self, evidence: &TaskEvidence, tree: Tree) -> Result<(), String> {
        let outcome = serde_json::to_value(evidence.outcome).map_err(err)?;
        let body = serde_json::to_string(evidence).map_err(err)?;
        let tree = serde_json::to_string(&tree.compact()).map_err(err)?;
        if self.is_purged(&evidence.session_id) {
            return Ok(());
        }
        lock(&self.conn)
            .execute(
                "INSERT OR REPLACE INTO evidence (id, session_id, at, outcome, body, tree)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![
                    evidence.id,
                    evidence.session_id,
                    evidence.at as i64,
                    outcome.as_str(),
                    body,
                    tree
                ],
            )
            .map_err(err)?;
        Ok(())
    }

    /// One record of a session, with the state it holds for.
    pub(crate) fn evidence_of(
        &self,
        session_id: &str,
        id: &str,
    ) -> Result<(TaskEvidence, Tree), String> {
        let row = lock(&self.conn).query_row(
            "SELECT body, tree FROM evidence WHERE session_id = ?1 AND id = ?2",
            params![session_id, id],
            |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
        );
        let (body, tree) = row.map_err(|_| "The record of this change is gone.".to_string())?;
        Ok((
            serde_json::from_str(&body).map_err(err)?,
            serde_json::from_str(&tree).map_err(err)?,
        ))
    }

    /// The latest records of a session, newest first, with the state each holds for.
    fn evidence(&self, session_id: &str) -> Result<Vec<(TaskEvidence, Tree)>, String> {
        let conn = lock(&self.conn);
        let mut statement = conn
            .prepare(
                "SELECT body, tree FROM evidence WHERE session_id = ?1
                 ORDER BY at DESC, rowid DESC LIMIT ?2",
            )
            .map_err(err)?;
        let rows = statement
            .query_map(params![session_id, MAX_LIVE as i64], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
            })
            .map_err(err)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(err)?;
        Ok(rows
            .iter()
            .filter_map(|(body, tree)| {
                Some((
                    serde_json::from_str(body).ok()?,
                    serde_json::from_str(tree).ok()?,
                ))
            })
            .collect())
    }
}

/// Files the latest turns of a session changed, relative to its project.
pub(crate) fn changed_files(
    store: &Store,
    session_id: &str,
) -> Result<std::collections::BTreeSet<String>, String> {
    let kept = store.evidence(session_id)?;
    Ok(kept
        .into_iter()
        .flat_map(|(e, _)| e.files.into_iter().map(|f| f.path))
        .collect())
}

/// The latest evidence of a session, newest first, against the project as it is now.
pub(crate) fn live(
    store: &Store,
    session_id: &str,
    project: &str,
) -> Result<Vec<TaskEvidence>, String> {
    let kept = store.evidence(session_id)?;
    let root = PathBuf::from(project);
    let there = root.is_dir();
    let reviews = store.reviews(session_id)?;
    let trees: Vec<&Tree> = kept
        .iter()
        .map(|(_, tree)| tree)
        .chain(reviews.iter().map(|(_, tree)| tree))
        .collect();
    let moved = if there {
        moved(&root, &trees)
    } else {
        Vec::new()
    };
    let of_reviews = moved.get(kept.len()..).unwrap_or_default().to_vec();
    let mut out: Vec<TaskEvidence> = kept
        .into_iter()
        .enumerate()
        .map(|(i, (mut evidence, _))| {
            evidence.changed_since = moved.get(i).copied();
            evidence
        })
        .collect();
    let reviews = reviews.into_iter().map(|(review, _)| review).collect();
    crate::second_opinion::attach(&mut out, reviews, &of_reviews);
    Ok(out)
}

#[cfg(test)]
#[path = "evidence_tests.rs"]
mod tests;
