//! Where a change really is: the project's targets (a published site, a deployed service,
//! an installed app), the version or commit each one answers with, and which commits of
//! the repository it has. A target answers through a command, a URL, something Henia
//! knows itself, or the last mark made after a deployment.

use std::path::Path;

use henia_provider::ToolDef;
use rusqlite::params;
use serde_json::{json, Value};

use crate::promises::project_key;
use crate::safe_git::read as git;
use crate::store::Store;
use crate::{lock, now_ms};

pub(crate) const NAME: &str = "where_is_my_change";

pub(crate) const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS targets (
    project TEXT NOT NULL, name TEXT NOT NULL, command TEXT, url TEXT, builtin TEXT,
    marked TEXT, marked_at INTEGER, PRIMARY KEY (project, name));
";

/// The Henia app that runs this session.
pub(crate) const HENIA_APP: &str = "henia_app";
/// The Henia module on the connected Office servers.
pub(crate) const HENIA_OFFICE: &str = "henia_office";

const MAX_TARGETS: usize = 20;
const SHOWN_COMMITS: usize = 15;

fn err(e: impl std::fmt::Display) -> String {
    format!("Storage error: {e}")
}

#[derive(Debug, Clone, Default)]
pub(crate) struct Target {
    pub name: String,
    pub command: Option<String>,
    pub url: Option<String>,
    pub builtin: Option<String>,
    pub marked: Option<String>,
    pub marked_at: Option<i64>,
}

pub(crate) fn list(store: &Store, project: &str) -> Result<Vec<Target>, String> {
    let conn = lock(&store.conn);
    let mut statement = conn
        .prepare(
            "SELECT name, command, url, builtin, marked, marked_at
             FROM targets WHERE project = ?1 ORDER BY name",
        )
        .map_err(err)?;
    let found = statement
        .query_map(params![project_key(project)], |r| {
            Ok(Target {
                name: r.get(0)?,
                command: r.get(1)?,
                url: r.get(2)?,
                builtin: r.get(3)?,
                marked: r.get(4)?,
                marked_at: r.get(5)?,
            })
        })
        .map_err(err)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(err)?;
    Ok(found)
}

fn name_of(args: &Value) -> Result<String, String> {
    args["name"]
        .as_str()
        .map(str::trim)
        .filter(|n| !n.is_empty() && n.chars().count() <= 80)
        .map(str::to_string)
        .ok_or_else(|| "`name` is needed: the target, up to 80 characters.".into())
}

fn set(store: &Store, project: &str, args: &Value) -> Result<String, String> {
    let name = name_of(args)?;
    let field = |key: &str| {
        args[key]
            .as_str()
            .map(str::trim)
            .filter(|v| !v.is_empty() && v.len() <= 2000)
            .map(str::to_string)
    };
    let (command, url, builtin) = (field("command"), field("url"), field("builtin"));
    if [&command, &url, &builtin]
        .iter()
        .filter(|v| v.is_some())
        .count()
        > 1
    {
        return Err(
            "Give one of `command`, `url` or `builtin`, or none for a target marked by hand."
                .into(),
        );
    }
    if let Some(url) = &url {
        if !url.starts_with("https://") && !url.starts_with("http://") {
            return Err("`url` must start with http:// or https://.".into());
        }
    }
    if let Some(builtin) = &builtin {
        if builtin != HENIA_APP && builtin != HENIA_OFFICE {
            return Err(format!("`builtin` is {HENIA_APP} or {HENIA_OFFICE}."));
        }
    }
    let all = list(store, project)?;
    if all.len() >= MAX_TARGETS && !all.iter().any(|t| t.name == name) {
        return Err(format!("A project keeps at most {MAX_TARGETS} targets."));
    }
    lock(&store.conn)
        .execute(
            "INSERT INTO targets (project, name, command, url, builtin) VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT (project, name) DO UPDATE SET command = ?3, url = ?4, builtin = ?5",
            params![project_key(project), name, command, url, builtin],
        )
        .map_err(err)?;
    Ok(format!("Target \"{name}\" saved."))
}

fn mark(store: &Store, project: &str, args: &Value) -> Result<String, String> {
    let name = name_of(args)?;
    let value = args["value"].as_str().unwrap_or("HEAD").trim().to_string();
    if value.is_empty() || value.len() > 100 {
        return Err("`value` is a commit or a version.".into());
    }
    // A version stays as written; anything else must be a commit of this repository.
    let kept = if version_in(&value).as_deref() == Some(value.as_str()) {
        value
    } else {
        commit_of(project, &value)
            .ok_or(format!("`{value}` is not a commit of this repository."))?
    };
    let changed = lock(&store.conn)
        .execute(
            "UPDATE targets SET marked = ?3, marked_at = ?4 WHERE project = ?1 AND name = ?2",
            params![project_key(project), name, kept, now_ms() as i64],
        )
        .map_err(err)?;
    if changed == 0 {
        return Err(format!(
            "There is no target \"{name}\": add it with action set."
        ));
    }
    Ok(format!("Marked \"{name}\" as having {}.", short(&kept)))
}

fn remove(store: &Store, project: &str, args: &Value) -> Result<String, String> {
    let name = name_of(args)?;
    let changed = lock(&store.conn)
        .execute(
            "DELETE FROM targets WHERE project = ?1 AND name = ?2",
            params![project_key(project), name],
        )
        .map_err(err)?;
    Ok(if changed == 0 {
        format!("There is no target \"{name}\".")
    } else {
        format!("Removed the target \"{name}\".")
    })
}

/// The actions that only write Henia's own list. `None` for `status`.
pub(crate) fn edit(store: &Store, project: &str, args: &Value) -> Option<Result<String, String>> {
    match args["action"].as_str().unwrap_or("status") {
        "status" => None,
        "set" => Some(set(store, project, args)),
        "mark" => Some(mark(store, project, args)),
        "remove" => Some(remove(store, project, args)),
        other => Some(Err(format!(
            "`{other}` is not an action: use status, set, mark or remove."
        ))),
    }
}

fn short(value: &str) -> &str {
    if value.len() == 40 && value.bytes().all(|b| b.is_ascii_hexdigit()) {
        &value[..8]
    } else {
        value
    }
}

fn tokens(text: &str) -> impl Iterator<Item = &str> {
    text.split(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '+')))
        .map(|t| t.trim_matches(['.', '-']))
        .filter(|t| !t.is_empty())
}

/// The first version number in a text, as written (without a leading `v`).
fn version_in(text: &str) -> Option<String> {
    tokens(text).find_map(|token| {
        let token = token.strip_prefix('v').unwrap_or(token);
        let release = token.split(['-', '+']).next()?;
        let parts: Vec<_> = release.split('.').collect();
        (parts.len() >= 3
            && parts
                .iter()
                .all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit())))
        .then(|| token.to_string())
    })
}

fn sha_in(text: &str) -> Option<String> {
    tokens(text)
        .find(|t| {
            (7..=40).contains(&t.len())
                && t.bytes().all(|b| b.is_ascii_hexdigit())
                && t.bytes().any(|b| b.is_ascii_digit())
                && (t.len() == 40 || t.bytes().any(|b| b.is_ascii_alphabetic()))
        })
        .map(str::to_string)
}

/// What a target answered.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct Answer {
    pub commit: Option<String>,
    pub version: Option<String>,
    /// Built from a tree with uncommitted changes.
    pub dirty: bool,
}

/// JSON with `commit` and `version`, or any text that holds one of them.
pub(crate) fn parse(text: &str) -> Option<Answer> {
    let answer = match serde_json::from_str::<Value>(text.trim()) {
        Ok(Value::Object(object)) => Answer {
            commit: object
                .get("commit")
                .and_then(Value::as_str)
                .and_then(sha_in),
            version: object
                .get("version")
                .and_then(Value::as_str)
                .and_then(version_in),
            dirty: object.get("dirty").and_then(Value::as_bool) == Some(true),
        },
        _ => {
            let lower = text.to_ascii_lowercase();
            // A web page is not an answer: it is full of things that look like hashes.
            if lower.contains("<html") || lower.contains("<!doctype") {
                return None;
            }
            Answer {
                commit: sha_in(text),
                version: version_in(text),
                dirty: false,
            }
        }
    };
    (answer.commit.is_some() || answer.version.is_some()).then_some(answer)
}

fn commit_of(project: &str, rev: &str) -> Option<String> {
    if rev.starts_with('-') {
        return None;
    }
    git(
        Path::new(project),
        &["rev-parse", "--verify", "-q", &format!("{rev}^{{commit}}")],
    )
    .map(|s| s.trim().to_string())
    .filter(|s| !s.is_empty())
}

/// The commit of a version: its tag, else the commit that says "Release <version>".
fn release_commit(project: &str, version: &str) -> Option<String> {
    for tag in [
        format!("refs/tags/v{version}"),
        format!("refs/tags/{version}"),
    ] {
        if let Some(commit) = commit_of(project, &tag) {
            return Some(commit);
        }
    }
    let escaped = version.replace('.', "\\.").replace('+', "\\+");
    let grep = format!("--grep=^Release v?{escaped}([^0-9A-Za-z.+-]|$)");
    for from in ["HEAD", "--all"] {
        let found = git(
            Path::new(project),
            &["log", "-E", &grep, "-1", "--format=%H", from],
        )
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
        if found.is_some() {
            return found;
        }
    }
    None
}

fn has(project: &str, commit: &str, deployed: &str) -> bool {
    git(
        Path::new(project),
        &["merge-base", "--is-ancestor", commit, deployed],
    )
    .is_some()
}

fn subject(project: &str, commit: &str) -> String {
    git(
        Path::new(project),
        &["log", "-1", "--format=%h %s", commit, "--"],
    )
    .map(|s| s.trim().to_string())
    .unwrap_or_else(|| short(commit).to_string())
}

/// The lines about one target. `wanted` are the commits asked about; without them, what of
/// the current branch the target lacks.
pub(crate) fn report(
    project: &str,
    name: &str,
    source: &str,
    answer: &Answer,
    wanted: &[String],
) -> String {
    let mut seen = Vec::new();
    if let Some(version) = &answer.version {
        seen.push(format!("version {version}"));
    }
    if let Some(commit) = &answer.commit {
        seen.push(format!("commit {}", short(commit)));
    }
    if answer.dirty {
        seen.push("built with uncommitted changes".into());
    }
    let mut out = format!("## {name}: {} (from {source})", seen.join(", "));
    let deployed = match &answer.commit {
        Some(commit) => commit_of(project, commit),
        None => answer
            .version
            .as_deref()
            .and_then(|v| release_commit(project, v)),
    };
    let Some(deployed) = deployed else {
        out.push_str("\nIts commit is not known here (not fetched, or no tag or \"Release <version>\" commit): nothing can be said about particular commits.");
        return out;
    };
    if answer.commit.is_none() {
        out.push_str(&format!("\nThat is {}.", subject(project, &deployed)));
    }
    if !wanted.is_empty() {
        for rev in wanted {
            match commit_of(project, rev) {
                None => out.push_str(&format!("\n- {rev}: not a commit of this repository")),
                Some(commit) => out.push_str(&format!(
                    "\n- {}: {}",
                    if has(project, &commit, &deployed) {
                        "there"
                    } else {
                        "NOT there"
                    },
                    subject(project, &commit)
                )),
            }
        }
        return out;
    }
    let range = format!("{deployed}..HEAD");
    let count: usize = git(Path::new(project), &["rev-list", "--count", &range, "--"])
        .and_then(|s| s.trim().parse().ok())
        .unwrap_or(0);
    if count == 0 {
        out.push_str("\nIt has every commit of the current branch.");
        return out;
    }
    out.push_str(&format!(
        "\n{count} commit(s) of the current branch are NOT there:"
    ));
    let limit = format!("-{SHOWN_COMMITS}");
    for line in git(
        Path::new(project),
        &["log", &limit, "--format=%h %s", &range, "--"],
    )
    .unwrap_or_default()
    .lines()
    {
        out.push_str(&format!("\n- {line}"));
    }
    if count > SHOWN_COMMITS {
        out.push_str(&format!("\n- and {} older", count - SHOWN_COMMITS));
    }
    out
}

/// The answer a mark stands for.
pub(crate) fn marked(target: &Target) -> Option<Answer> {
    parse(target.marked.as_deref()?)
}

pub(crate) fn tool_def() -> ToolDef {
    ToolDef {
        name: NAME.into(),
        description: "Which commits each deployment target of the project already has. status (default): every target's version or commit and what it lacks; `commits` asks about particular ones. set: add or change a target by `name` with one source: `command` (prints a commit or version), `url` (JSON with commit and version, or text), `builtin` henia_app or henia_office, or none. mark: after a deployment, record what a target now has (`value`, default HEAD). remove.".into(),
        parameters: json!({
            "type": "object",
            "properties": {
                "action": { "type": "string", "enum": ["status", "set", "mark", "remove"] },
                "name": { "type": "string" },
                "command": { "type": "string" },
                "url": { "type": "string" },
                "builtin": { "type": "string", "enum": [HENIA_APP, HENIA_OFFICE] },
                "value": { "type": "string", "description": "mark: commit or version, default HEAD." },
                "commits": { "type": "array", "items": { "type": "string" }, "description": "status: commits to look for." }
            }
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::promises::tests::git as run;

    #[test]
    fn answers_are_read_from_json_and_text_but_not_from_pages() {
        let json = parse(r#"{"version":"0.1.59","commit":"afca4cb","dirty":true}"#).unwrap();
        assert_eq!(json.commit.as_deref(), Some("afca4cb"));
        assert_eq!(json.version.as_deref(), Some("0.1.59"));
        assert!(json.dirty);
        assert_eq!(
            parse("henia v0.1.59\n").unwrap().version.as_deref(),
            Some("0.1.59")
        );
        assert_eq!(
            parse("at d6316b0 now").unwrap().commit.as_deref(),
            Some("d6316b0")
        );
        assert_eq!(parse("<!doctype html><script src=a1b2c3d4e5.js>"), None);
        assert_eq!(parse("1760000000"), None);
    }

    #[test]
    fn a_target_says_which_commits_it_has() {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("repo");
        std::fs::create_dir(&repo).unwrap();
        run(&repo, &["init", "-q"]);
        run(&repo, &["commit", "-q", "--allow-empty", "-m", "first"]);
        run(
            &repo,
            &[
                "commit",
                "-q",
                "--allow-empty",
                "-m",
                "Release 1.2.3 [skip ci]",
            ],
        );
        let released = run(&repo, &["rev-parse", "HEAD"]);
        run(
            &repo,
            &["commit", "-q", "--allow-empty", "-m", "a later fix"],
        );
        let fix = run(&repo, &["rev-parse", "HEAD"]);
        let project = repo.display().to_string();
        let store = Store::open(&dir.path().join("db")).unwrap();

        let version = parse("1.2.3").unwrap();
        let text = report(&project, "app", "mark", &version, &[]);
        assert!(text.contains("1 commit(s)"), "{text}");
        assert!(text.contains("a later fix"), "{text}");
        let text = report(
            &project,
            "app",
            "mark",
            &version,
            &[released.clone(), fix.clone(), "--all".into()],
        );
        assert!(text.contains("- there: "), "{text}");
        assert!(text.contains("- NOT there: "), "{text}");
        assert!(text.contains("--all: not a commit"), "{text}");
        // A longer version that starts the same is another release.
        assert!(release_commit(&project, "1.2").is_none());

        let call = |args: Value| edit(&store, &project, &args).unwrap();
        assert!(call(json!({"action":"mark","name":"phone"})).is_err());
        call(json!({"action":"set","name":"phone","url":"https://app.example/version.json"}))
            .unwrap();
        assert!(call(json!({"action":"set","name":"x","url":"file:///etc"})).is_err());
        assert!(call(json!({"action":"set","name":"x","url":"https://a","command":"b"})).is_err());
        call(json!({"action":"mark","name":"phone"})).unwrap();
        let kept = list(&store, &project).unwrap();
        assert_eq!(kept[0].marked.as_deref(), Some(fix.as_str()));
        assert_eq!(marked(&kept[0]).unwrap().commit, Some(fix));
        call(json!({"action":"remove","name":"phone"})).unwrap();
        assert!(list(&store, &project).unwrap().is_empty());
        assert!(edit(&store, &project, &json!({})).is_none());
    }
}
