//! The shared board of a project: sessions working on it at the same time (and their
//! subagents and subsessions) claim files or areas, post what they did, hand over notes
//! and read what the others do. A claim warns, it never blocks: an agent that edits a file
//! another working session claimed is told so in the edit's result.
//!
//! Claims live only while their session works: they go when its turn ends, when it is
//! archived or deleted, and when Henia starts. Posts stay, the newest few hundred.

use std::collections::HashMap;
use std::path::Path;
use std::sync::{LazyLock, Mutex};

use henia_protocol::{BoardClaim, BoardPost, BoardPostKind, BoardView, Event};
use serde_json::{json, Value};

use crate::app::Shared;
use crate::lock;

pub const READ: &str = "board_read";
pub const POST: &str = "board_post";
pub const CLAIM: &str = "board_claim";
pub const RELEASE: &str = "board_release";
pub const NAMES: [&str; 4] = [READ, POST, CLAIM, RELEASE];

const KEEP_POSTS: usize = 300;
const MAX_TEXT: usize = 2000;
const MAX_PATHS: usize = 40;
/// A claim older than this is gone even if its session never stopped.
const CLAIM_TTL_MS: u64 = 8 * 3600 * 1000;

/// Claims by project, in memory: they never outlive the run of Henia.
static CLAIMS: LazyLock<Mutex<HashMap<String, Vec<BoardClaim>>>> = LazyLock::new(Default::default);

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or_default()
}

/// The original project of a copy, so a session in a copy shares the board.
pub fn project_of(project: &str) -> String {
    crate::workspace::origin_of(project).unwrap_or_else(|| project.to_string())
}

fn key(project: &str) -> String {
    format!("board:{}", project_of(project))
}

fn posts(shared: &Shared, project: &str) -> Vec<BoardPost> {
    shared
        .store
        .json_setting(&key(project))
        .ok()
        .flatten()
        .unwrap_or_default()
}

/// A path as the board keeps it: relative to the project, with `/`, without `./`.
pub fn normalize(project: &Path, path: &str) -> String {
    let path = path.trim().replace('\\', "/");
    let rel = Path::new(&path)
        .strip_prefix(project)
        .map(|p| p.to_string_lossy().replace('\\', "/"))
        .unwrap_or(path.clone());
    // A copy's path names the same file in the original.
    let rel = rel
        .trim_start_matches("./")
        .trim_end_matches('/')
        .to_string();
    if rel.is_empty() {
        ".".into()
    } else {
        rel
    }
}

/// Whether a claimed path (a file, a folder or a glob) covers a file.
pub fn covers(claim: &str, file: &str) -> bool {
    let claim = claim.trim_end_matches('/');
    if claim == "." || claim == "*" || claim == "**" {
        return true;
    }
    if claim.contains(['*', '?', '[']) {
        return globset::Glob::new(claim)
            .map(|g| g.compile_matcher().is_match(file))
            .unwrap_or(false);
    }
    file == claim || file.starts_with(&format!("{claim}/"))
}

pub(crate) fn view(shared: &Shared, project: &str) -> BoardView {
    let origin = project_of(project);
    let now = now_ms();
    let claims = {
        let mut all = lock(&CLAIMS);
        let list = all.entry(origin.clone()).or_default();
        list.retain(|c| now.saturating_sub(c.at) < CLAIM_TTL_MS);
        list.clone()
    };
    BoardView {
        project: origin,
        claims,
        posts: posts(shared, project),
    }
}

fn changed(shared: &Shared, project: &str) {
    let board = view(shared, project);
    let _ = shared
        .events
        .send((String::new(), Event::BoardUpdated { board }));
}

fn add_post(shared: &Shared, project: &str, post: BoardPost) -> Result<(), String> {
    let mut all = posts(shared, project);
    all.push(post);
    let extra = all.len().saturating_sub(KEEP_POSTS);
    all.drain(..extra);
    shared.store.set_json_setting(&key(project), &all)
}

fn cut(text: &str) -> String {
    match text.trim().char_indices().nth(MAX_TEXT) {
        Some((at, _)) => format!("{}...", &text.trim()[..at]),
        None => text.trim().to_string(),
    }
}

/// Who posts or claims.
#[derive(Debug, Clone)]
pub struct Author {
    pub session_id: String,
    pub title: String,
}

pub(crate) fn post(
    shared: &Shared,
    project: &str,
    author: &Author,
    kind: BoardPostKind,
    text: &str,
    paths: Vec<String>,
) -> Result<BoardPost, String> {
    let text = cut(text);
    if text.is_empty() {
        return Err("The post is empty: say what you did or what the others should know.".into());
    }
    let post = BoardPost {
        id: crate::new_id(),
        session_id: author.session_id.clone(),
        session_title: author.title.clone(),
        kind,
        text,
        paths: paths.into_iter().take(MAX_PATHS).collect(),
        at: now_ms(),
    };
    add_post(shared, project, post.clone())?;
    changed(shared, project);
    Ok(post)
}

/// The claims of other sessions that cover a file.
pub fn conflicts(project: &str, session_id: &str, file: &str) -> Vec<BoardClaim> {
    let origin = project_of(project);
    let now = now_ms();
    lock(&CLAIMS)
        .get(&origin)
        .map(|list| {
            list.iter()
                .filter(|c| c.session_id != session_id && now.saturating_sub(c.at) < CLAIM_TTL_MS)
                .filter(|c| c.paths.iter().any(|p| covers(p, file)))
                .cloned()
                .collect()
        })
        .unwrap_or_default()
}

/// Claims paths for a session. Other sessions' claims on the same files do not stop it:
/// they come back, so the agent can coordinate.
pub(crate) fn claim(
    shared: &Shared,
    project: &str,
    author: &Author,
    paths: Vec<String>,
    note: Option<String>,
) -> Result<(BoardClaim, Vec<BoardClaim>), String> {
    let root = Path::new(project);
    let paths: Vec<String> = paths
        .iter()
        .map(|p| normalize(root, p))
        .filter(|p| !p.is_empty())
        .take(MAX_PATHS)
        .collect();
    if paths.is_empty() {
        return Err("Name the files, folders or globs to claim.".into());
    }
    for p in &paths {
        if p.starts_with("../") || p.contains("/../") || Path::new(p).is_absolute() {
            return Err(format!("{p} is outside the project."));
        }
    }
    let origin = project_of(project);
    let claim = BoardClaim {
        id: crate::new_id(),
        session_id: author.session_id.clone(),
        session_title: author.title.clone(),
        paths: paths.clone(),
        note: note.map(|n| cut(&n)).filter(|n| !n.is_empty()),
        at: now_ms(),
    };
    let others: Vec<BoardClaim> = {
        let all = lock(&CLAIMS);
        all.get(&origin)
            .map(|list| {
                list.iter()
                    .filter(|c| c.session_id != author.session_id)
                    .filter(|c| {
                        c.paths.iter().any(|theirs| {
                            paths
                                .iter()
                                .any(|mine| covers(theirs, mine) || covers(mine, theirs))
                        })
                    })
                    .cloned()
                    .collect()
            })
            .unwrap_or_default()
    };
    lock(&CLAIMS).entry(origin).or_default().push(claim.clone());
    changed(shared, project);
    Ok((claim, others))
}

/// Lets go of a session's claims: one by id, those on some paths, or all of them.
/// Returns how many went.
pub(crate) fn release(
    shared: &Shared,
    project: &str,
    session_id: Option<&str>,
    claim_id: Option<&str>,
    paths: &[String],
) -> usize {
    let origin = project_of(project);
    let root = Path::new(project);
    let paths: Vec<String> = paths.iter().map(|p| normalize(root, p)).collect();
    let gone = {
        let mut all = lock(&CLAIMS);
        let Some(list) = all.get_mut(&origin) else {
            return 0;
        };
        let before = list.len();
        list.retain_mut(|c| {
            if session_id.is_some_and(|s| s != c.session_id) {
                return true;
            }
            if let Some(id) = claim_id {
                return c.id != id;
            }
            if paths.is_empty() {
                return false;
            }
            c.paths.retain(|p| !paths.contains(p));
            !c.paths.is_empty()
        });
        before - list.len()
    };
    if gone > 0 || !paths.is_empty() {
        changed(shared, project);
    }
    gone
}

/// A session stopped: its claims go, wherever they were.
pub(crate) fn session_stopped(shared: &Shared, session_id: &str) {
    let projects: Vec<String> = {
        let mut all = lock(&CLAIMS);
        let mut touched = Vec::new();
        for (project, list) in all.iter_mut() {
            let before = list.len();
            list.retain(|c| c.session_id != session_id);
            if list.len() != before {
                touched.push(project.clone());
            }
        }
        touched
    };
    for project in projects {
        changed(shared, &project);
    }
}

/// What the model reads for the board.
pub fn text(board: &BoardView, me: &str, limit: usize) -> String {
    let mut out = String::new();
    if board.claims.is_empty() {
        out.push_str("No claims.");
    } else {
        out.push_str("Claims (a session working on these now):");
        for c in &board.claims {
            let who = if c.session_id == me {
                "you"
            } else {
                c.session_title.as_str()
            };
            out.push_str(&format!("\n- [{}] {who}: {}", c.id, c.paths.join(", ")));
            if let Some(note) = &c.note {
                out.push_str(&format!(" ({note})"));
            }
        }
    }
    let skip = board.posts.len().saturating_sub(limit);
    if board.posts.is_empty() {
        out.push_str("\nNo posts yet.");
    } else {
        out.push_str("\nPosts, oldest first:");
        for p in board.posts.iter().skip(skip) {
            let kind = match p.kind {
                BoardPostKind::Done => "done",
                BoardPostKind::Note => "note",
                BoardPostKind::Handover => "handover",
                BoardPostKind::System => "henia",
            };
            let who = if p.session_id == me {
                "you"
            } else {
                p.session_title.as_str()
            };
            let at = chrono::DateTime::from_timestamp_millis(p.at as i64)
                .map(|d| d.with_timezone(&chrono::Local).format("%H:%M").to_string())
                .unwrap_or_default();
            out.push_str(&format!("\n- {at} {who} [{kind}]: {}", p.text));
            if !p.paths.is_empty() {
                out.push_str(&format!(" ({})", p.paths.join(", ")));
            }
        }
    }
    out
}

/// The note added to an edit's result when another working session claimed the file.
pub fn warning(file: &str, claims: &[BoardClaim]) -> Option<String> {
    let first = claims.first()?;
    let mut out = format!(
        "[Board: {file} is claimed by the session \"{}\"",
        first.session_title
    );
    if let Some(note) = &first.note {
        out.push_str(&format!(" ({note})"));
    }
    if claims.len() > 1 {
        out.push_str(&format!(" and {} more", claims.len() - 1));
    }
    out.push_str(
        ". It is working on it now: coordinate with board_post, or leave the file to it.]",
    );
    Some(out)
}

pub fn defs() -> Vec<henia_provider::ToolDef> {
    let def = |name: &str, description: &str, parameters: Value| henia_provider::ToolDef {
        name: name.into(),
        description: description.into(),
        parameters,
    };
    vec![
        def(
            READ,
            "Read the project's shared board: which files other sessions working on this project now have claimed, and their posts (what they did, notes, hand-overs). Read it before larger changes when other sessions may be at work.",
            json!({ "type": "object", "properties": { "limit": { "type": "integer", "description": "Posts to show, default 30." } } }),
        ),
        def(
            POST,
            "Post to the project's shared board for the other sessions: `done` (what you did), `note`, or `handover` (what the next one should take over), with the paths it is about.",
            json!({ "type": "object", "properties": {
                "kind": { "type": "string", "enum": ["done", "note", "handover"] },
                "text": { "type": "string" },
                "paths": { "type": "array", "items": { "type": "string" } }
            }, "required": ["text"] }),
        ),
        def(
            CLAIM,
            "Claim files, folders or globs you are about to change, so other sessions are warned before they edit them. Claims end when your turn ends. Returns any other session's claim on the same files.",
            json!({ "type": "object", "properties": {
                "paths": { "type": "array", "items": { "type": "string" } },
                "note": { "type": "string", "description": "What you are doing there, in a few words." }
            }, "required": ["paths"] }),
        ),
        def(
            RELEASE,
            "Release your claims on the board: the given paths, or all of them.",
            json!({ "type": "object", "properties": {
                "paths": { "type": "array", "items": { "type": "string" } }
            } }),
        ),
    ]
}

pub fn strings(args: &Value, key: &str) -> Vec<String> {
    args[key]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|v| v.as_str().map(str::trim).filter(|s| !s.is_empty()))
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn claims_cover_files_folders_and_globs() {
        assert!(covers("src/a.ts", "src/a.ts"));
        assert!(covers("src", "src/deep/a.ts"));
        assert!(covers("src/", "src/a.ts"));
        assert!(!covers("src", "srcs/a.ts"));
        assert!(covers("src/**/*.css", "src/x/y.css"));
        assert!(!covers("src/**/*.css", "src/x/y.ts"));
        assert!(covers(".", "anything"));
        let root = Path::new("/p/proj");
        assert_eq!(normalize(root, "./src/a.ts"), "src/a.ts");
        assert_eq!(normalize(root, "src\\b.ts"), "src/b.ts");
        assert_eq!(normalize(root, "/p/proj/src/c.ts"), "src/c.ts");
    }

    #[test]
    fn warnings_name_the_holder() {
        let claim = BoardClaim {
            id: "c1".into(),
            session_id: "s2".into(),
            session_title: "Sidebar redesign".into(),
            paths: vec!["src/Sidebar.tsx".into()],
            note: Some("moving the groups".into()),
            at: 0,
        };
        let text = warning("src/Sidebar.tsx", &[claim]).unwrap();
        assert!(
            text.contains("\"Sidebar redesign\" (moving the groups)"),
            "{text}"
        );
        assert!(warning("x", &[]).is_none());
    }
}
