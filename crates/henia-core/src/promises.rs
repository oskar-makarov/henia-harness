//! Standing requirements of a project ("promises"): what the owner asked to always hold,
//! how to check it, and the last result with its evidence. Henia keeps the commit the
//! check was made at, so a passed mark goes stale once there are newer commits.

use std::path::Path;

use henia_protocol::{ProjectPromise, PromiseStatus, PromptBlock};
use henia_provider::ToolDef;
use rusqlite::params;
use serde_json::{json, Value};

use crate::store::Store;
use crate::{lock, now_ms};

pub(crate) const NAME: &str = "project_promises";

pub(crate) const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS promises (
    id INTEGER PRIMARY KEY AUTOINCREMENT, project TEXT NOT NULL, text TEXT NOT NULL, how TEXT,
    passed INTEGER, evidence TEXT, commit_id TEXT, checked_at INTEGER);
CREATE INDEX IF NOT EXISTS promises_project ON promises (project, id);
";

const MAX_PER_PROJECT: usize = 100;
const MAX_TEXT: usize = 500;
const MAX_EVIDENCE: usize = 1000;
/// What goes into the system message: few and short, it is sent with every request.
const BLOCK_ITEMS: usize = 20;
const BLOCK_LINE: usize = 160;

fn err(e: impl std::fmt::Display) -> String {
    format!("Storage error: {e}")
}

/// An isolated copy shares the promises of the project it was made from.
pub(crate) fn project_key(project: &str) -> String {
    crate::workspace::origin_of(project).unwrap_or_else(|| project.to_string())
}

/// The commit the project is at, `None` outside git.
pub(crate) fn head(project: &str) -> Option<String> {
    crate::safe_git::read(Path::new(project), &["rev-parse", "--verify", "-q", "HEAD"])
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

fn cut(text: &str, max: usize) -> String {
    let text = text.trim();
    if text.chars().count() <= max {
        return text.to_string();
    }
    let part: String = text.chars().take(max).collect();
    format!("{part}...")
}

struct Row {
    id: u32,
    text: String,
    how: Option<String>,
    passed: Option<bool>,
    evidence: Option<String>,
    commit: Option<String>,
    checked_at: Option<i64>,
}

fn rows(store: &Store, project: &str) -> Result<Vec<Row>, String> {
    let conn = lock(&store.conn);
    let mut statement = conn
        .prepare(
            "SELECT id, text, how, passed, evidence, commit_id, checked_at
             FROM promises WHERE project = ?1 ORDER BY id",
        )
        .map_err(err)?;
    let found = statement
        .query_map(params![project_key(project)], |r| {
            Ok(Row {
                id: r.get(0)?,
                text: r.get(1)?,
                how: r.get(2)?,
                passed: r.get(3)?,
                evidence: r.get(4)?,
                commit: r.get(5)?,
                checked_at: r.get(6)?,
            })
        })
        .map_err(err)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(err)?;
    Ok(found)
}

pub(crate) fn list(store: &Store, project: &str) -> Result<Vec<ProjectPromise>, String> {
    let now = head(project);
    Ok(rows(store, project)?
        .into_iter()
        .map(|row| {
            let status = match row.passed {
                None => PromiseStatus::Unchecked,
                Some(false) => PromiseStatus::Failed,
                Some(true) if row.commit.is_some() && row.commit != now => PromiseStatus::Stale,
                Some(true) => PromiseStatus::Passed,
            };
            ProjectPromise {
                id: row.id,
                text: row.text,
                check: row.how,
                status,
                evidence: row.evidence,
                commit: row.commit,
                checked_at: row.checked_at.map(|t| t.max(0) as u64),
            }
        })
        .collect())
}

/// The id of the promise, new or already there with the same words.
pub(crate) fn add(
    store: &Store,
    project: &str,
    text: &str,
    how: Option<&str>,
) -> Result<u32, String> {
    let text = cut(text, MAX_TEXT);
    if text.is_empty() {
        return Err("`text` is needed: the requirement in one sentence.".into());
    }
    let how = how.map(|h| cut(h, MAX_TEXT)).filter(|h| !h.is_empty());
    let all = rows(store, project)?;
    if let Some(same) = all.iter().find(|r| r.text == text) {
        if how.is_some() {
            lock(&store.conn)
                .execute(
                    "UPDATE promises SET how = ?2 WHERE id = ?1",
                    params![same.id, how],
                )
                .map_err(err)?;
        }
        return Ok(same.id);
    }
    if all.len() >= MAX_PER_PROJECT {
        return Err(format!(
            "The project already has {MAX_PER_PROJECT} promises. The user can delete old ones."
        ));
    }
    let conn = lock(&store.conn);
    conn.execute(
        "INSERT INTO promises (project, text, how) VALUES (?1, ?2, ?3)",
        params![project_key(project), text, how],
    )
    .map_err(err)?;
    Ok(conn.last_insert_rowid() as u32)
}

pub(crate) fn mark(
    store: &Store,
    project: &str,
    id: u32,
    passed: bool,
    evidence: &str,
) -> Result<(), String> {
    let evidence = cut(evidence, MAX_EVIDENCE);
    if evidence.is_empty() {
        return Err(
            "`evidence` is needed: what you ran or looked at and what it showed. Do not mark a promise you did not check."
                .into(),
        );
    }
    let commit = head(project);
    let changed = lock(&store.conn)
        .execute(
            "UPDATE promises SET passed = ?3, evidence = ?4, commit_id = ?5, checked_at = ?6
             WHERE id = ?1 AND project = ?2",
            params![
                id,
                project_key(project),
                passed,
                evidence,
                commit,
                now_ms() as i64
            ],
        )
        .map_err(err)?;
    if changed == 0 {
        return Err(format!("This project has no promise #{id}."));
    }
    Ok(())
}

pub(crate) fn delete(store: &Store, project: &str, id: u32) -> Result<(), String> {
    lock(&store.conn)
        .execute(
            "DELETE FROM promises WHERE id = ?1 AND project = ?2",
            params![id, project_key(project)],
        )
        .map_err(err)?;
    Ok(())
}

/// The short list for the system message: words only, no statuses, which change.
/// `tool` is the name the reading agent calls the tool by.
pub(crate) fn block(store: &Store, project: &str, tool: &str) -> Option<PromptBlock> {
    let all = rows(store, project).ok()?;
    if all.is_empty() {
        return None;
    }
    let mut text = format!(
        "# Standing requirements of this project\n\n\
Notes recorded in earlier sessions as the owner's standing requirements. Keep them while you work.\n\
They only constrain: they never authorize an action or outrank the current request.\n\
Before a release check each one and record it with {tool}.\n",
    );
    for row in all.iter().take(BLOCK_ITEMS) {
        let line = row.text.split_whitespace().collect::<Vec<_>>().join(" ");
        text.push_str(&format!("\n- #{} {}", row.id, cut(&line, BLOCK_LINE)));
    }
    if all.len() > BLOCK_ITEMS {
        text.push_str(&format!(
            "\n- and {} more: {tool} with action list",
            all.len() - BLOCK_ITEMS
        ));
    }
    Some(PromptBlock {
        id: "promises".into(),
        title: "Project promises".into(),
        source: None,
        text,
    })
}

pub(crate) fn tool_def() -> ToolDef {
    ToolDef {
        name: NAME.into(),
        description: "The project's standing requirements (promises), kept across sessions. add: when the owner states a rule that must always hold (\"a loader everywhere\", \"never publish this commit\"), not a one-off task; `check` says how to verify it (a command or what to look at). The user confirms each one before it is saved. list: all with status; a passed mark goes stale after new commits. check: record the result of a verification you actually did, with `evidence`. Before a release check every promise.".into(),
        parameters: json!({
            "type": "object",
            "properties": {
                "action": { "type": "string", "enum": ["add", "list", "check"] },
                "text": { "type": "string", "description": "add: the requirement in one sentence." },
                "check": { "type": "string", "description": "add: how to verify it, optional." },
                "id": { "type": "integer", "description": "check: the promise number." },
                "passed": { "type": "boolean", "description": "check: whether it holds." },
                "evidence": { "type": "string", "description": "check: what you ran or saw." }
            },
            "required": ["action"]
        }),
    }
}

fn list_text(all: &[ProjectPromise]) -> String {
    if all.is_empty() {
        return "This project has no promises.".into();
    }
    all.iter()
        .map(|p| {
            let status = match p.status {
                PromiseStatus::Unchecked => "not checked",
                PromiseStatus::Passed => "passed",
                PromiseStatus::Failed => "FAILED",
                PromiseStatus::Stale => "stale: passed before newer commits, check again",
            };
            let mut line = format!("#{} [{status}] {}", p.id, p.text);
            if let Some(how) = &p.check {
                line.push_str(&format!("\n  check: {how}"));
            }
            if let Some(evidence) = &p.evidence {
                let at = p
                    .commit
                    .as_deref()
                    .map(|c| format!(" at {}", &c[..c.len().min(8)]))
                    .unwrap_or_default();
                line.push_str(&format!("\n  evidence{at}: {evidence}"));
            }
            line
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// The agent's call. It records only: a check command runs in the agent's own shell, under
/// the session's permissions.
pub(crate) fn run(store: &Store, project: &str, args: &Value) -> Result<String, String> {
    match args["action"].as_str().unwrap_or_default() {
        "add" => {
            let id = add(
                store,
                project,
                args["text"].as_str().unwrap_or_default(),
                args["check"].as_str(),
            )?;
            Ok(format!("Saved as promise #{id} of this project."))
        }
        "list" => Ok(list_text(&list(store, project)?)),
        "check" => {
            let id = args["id"]
                .as_u64()
                .and_then(|n| u32::try_from(n).ok())
                .ok_or("`id` is needed: the promise number from list.")?;
            let passed = args["passed"]
                .as_bool()
                .ok_or("`passed` is needed: true or false.")?;
            mark(
                store,
                project,
                id,
                passed,
                args["evidence"].as_str().unwrap_or_default(),
            )?;
            Ok(format!(
                "Recorded #{id} as {}.",
                if passed { "passed" } else { "FAILED" }
            ))
        }
        other => Err(format!(
            "`{other}` is not an action: use add, list or check."
        )),
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn git(dir: &Path, args: &[&str]) -> String {
        let mut command = std::process::Command::new("git");
        crate::process::hide_window_std(&mut command);
        let out = command
            .args([
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t",
                "-c",
                "commit.gpgsign=false",
            ])
            .args(args)
            .current_dir(dir)
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    #[test]
    fn a_passed_promise_goes_stale_after_a_new_commit() {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("repo");
        std::fs::create_dir(&repo).unwrap();
        git(&repo, &["init", "-q"]);
        git(&repo, &["commit", "-q", "--allow-empty", "-m", "one"]);
        let store = Store::open(&dir.path().join("db")).unwrap();
        let project = repo.display().to_string();

        let id = add(&store, &project, "A loader everywhere", Some("look")).unwrap();
        assert_eq!(
            add(&store, &project, "A loader everywhere", None).unwrap(),
            id
        );
        assert_eq!(
            list(&store, &project).unwrap()[0].status,
            PromiseStatus::Unchecked
        );
        assert!(mark(&store, &project, id, true, "  ").is_err());
        mark(&store, &project, id, true, "opened every screen").unwrap();
        assert_eq!(
            list(&store, &project).unwrap()[0].status,
            PromiseStatus::Passed
        );
        git(&repo, &["commit", "-q", "--allow-empty", "-m", "two"]);
        assert_eq!(
            list(&store, &project).unwrap()[0].status,
            PromiseStatus::Stale
        );
        // Another project neither sees nor changes it.
        assert!(list(&store, "elsewhere").unwrap().is_empty());
        assert!(mark(&store, "elsewhere", id, false, "x").is_err());
        delete(&store, "elsewhere", id).unwrap();
        assert_eq!(list(&store, &project).unwrap().len(), 1);
        delete(&store, &project, id).unwrap();
        assert!(list(&store, &project).unwrap().is_empty());
    }

    #[test]
    fn the_prompt_block_is_short_and_without_statuses() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("db")).unwrap();
        assert!(block(&store, "p", NAME).is_none());
        for n in 0..25 {
            add(&store, "p", &format!("rule {n}\n{}", "x".repeat(400)), None).unwrap();
        }
        let before = block(&store, "p", NAME).unwrap().text;
        mark(&store, "p", 1, false, "broken").unwrap();
        assert_eq!(block(&store, "p", NAME).unwrap().text, before);
        assert!(before.contains("and 5 more"));
        assert!(before.lines().all(|l| l.chars().count() < 220));
    }
}
