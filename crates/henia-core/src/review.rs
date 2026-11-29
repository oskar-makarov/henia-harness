//! Roles and a second opinion. A project (or all of them) gives "plan", "code" and
//! "review" to engines: new sessions start on the code engine, a session in plan mode
//! moves to the plan engine and back, and after a task that changed files a read-only
//! subagent on the review engine reads the diff and gives a short verdict.

use std::sync::Arc;

use henia_protocol::{
    AgentType, Event, HandoffReason, PermissionMode, Review, ReviewVerdict, RunTarget, SessionKind,
    TurnEnd,
};
use tokio_util::sync::CancellationToken;

use crate::agent::Session;
use crate::app::{NewSession, Shared};
use crate::engines::{roles, settings};

const DIFF_CHARS: usize = 40_000;
const COMMENTS: usize = 10;
const REVIEW_TYPE: &str = "review";

/// Serializes feedback edits with submission, so a new note cannot overwrite a resolution.
pub(crate) static FEEDBACK_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
pub(crate) const FEEDBACK: &str = "review_feedback";

pub(crate) fn feedback_def() -> henia_provider::ToolDef {
    henia_provider::ToolDef {
        name: FEEDBACK.into(),
        description: "List the user's submitted app feedback with screenshots and stable ids. After addressing a note, resolve it by comment_id; resolved:false reopens it. Only this session's submitted notes are accessible.".into(),
        parameters: serde_json::json!({
            "type": "object",
            "properties": {
                "action": { "type": "string", "enum": ["list", "resolve"] },
                "comment_id": { "type": "string" },
                "resolved": { "type": "boolean" }
            },
            "required": ["action"]
        }),
    }
}

pub(crate) fn feedback(
    store: &crate::store::Store,
    session_id: &str,
    args: &serde_json::Value,
    read_only: bool,
) -> Result<String, String> {
    let _guard = crate::lock(&FEEDBACK_LOCK);
    let mut draft = store.review_draft(session_id)?;
    match args["action"].as_str() {
        Some("list") => {}
        Some("resolve") => {
            if read_only {
                return Err("The session is in plan mode (read only).".into());
            }
            let id = args["comment_id"].as_str().ok_or("Give comment_id.")?;
            let comment = draft
                .comments
                .iter_mut()
                .find(|c| c.id == id && c.submitted)
                .ok_or("No submitted feedback has that id in this session.")?;
            comment.resolved = args["resolved"].as_bool().unwrap_or(true);
            store.save_review_draft(session_id, &draft)?;
        }
        _ => return Err("Use list or resolve.".into()),
    }
    draft.comments.retain(|c| c.submitted);
    serde_json::to_string(&draft).map_err(|e| e.to_string())
}

const INSTRUCTIONS: &str = "You review a change another engine just made in this project. \
Read the diff below and, where needed, the files around it. Do not change anything. \
Look for bugs, missing cases, broken behaviour and risky choices; skip style nits. \
Answer in exactly this shape, in the language of the task:\n\
VERDICT: approve or changes\n\
SUMMARY: one line\n\
- one comment per line, with the file and line where it applies (at most ten)";

/// The reviewer's answer as a verdict, a line and comments.
pub fn parse(answer: &str) -> (ReviewVerdict, String, Vec<String>) {
    let mut verdict = ReviewVerdict::Unclear;
    let mut summary = String::new();
    let mut comments = Vec::new();
    for line in answer.lines().map(str::trim) {
        let upper = line.to_ascii_uppercase();
        if let Some(rest) = upper.strip_prefix("VERDICT:") {
            let rest = rest.trim();
            verdict = if rest.starts_with("APPROVE") {
                ReviewVerdict::Approve
            } else if rest.starts_with("CHANGE") {
                ReviewVerdict::Changes
            } else {
                ReviewVerdict::Unclear
            };
        } else if upper.starts_with("SUMMARY:") {
            summary = line["SUMMARY:".len()..].trim().to_string();
        } else if let Some(comment) = line.strip_prefix("- ").or_else(|| line.strip_prefix("* ")) {
            if comments.len() < COMMENTS && !comment.trim().is_empty() {
                comments.push(comment.trim().to_string());
            }
        }
    }
    if summary.is_empty() {
        summary = answer
            .lines()
            .map(str::trim)
            .find(|l| !l.is_empty() && !l.to_ascii_uppercase().starts_with("VERDICT:"))
            .unwrap_or_default()
            .chars()
            .take(200)
            .collect();
    }
    (verdict, summary, comments)
}

fn review_type(target: RunTarget) -> AgentType {
    AgentType {
        name: REVIEW_TYPE.into(),
        description: "Reads the diff of the last task and gives a verdict.".into(),
        instructions: INSTRUCTIONS.into(),
        target: Some(target),
        tools: Some(vec![
            "read_file".into(),
            "list_dir".into(),
            "glob".into(),
            "grep".into(),
        ]),
        read_only: true,
        builtin: true,
    }
}

/// Reviews what the session's last task changed, when a review engine is set, the
/// setting is on and the diff is new. Runs as a read-only subagent of the session.
pub(crate) async fn review(shared: &Arc<Shared>, session: &Arc<Session>) -> Result<(), String> {
    let info = session.info();
    if info.kind != SessionKind::Main || !settings(&shared.store).auto_review {
        return Ok(());
    }
    let Some(target) = roles(&shared.store, Some(&info.project_path)).0.review else {
        return Ok(());
    };
    // Only a turn that changed files: the user's own uncommitted work is not reviewed.
    if !session.last_turn_edited() {
        return Ok(());
    }
    let project = std::path::PathBuf::from(&info.project_path);
    let Some(diff) = tokio::task::spawn_blocking(move || crate::safe_git::diff(&project, &[]))
        .await
        .ok()
        .flatten()
        .filter(|d| !d.trim().is_empty())
    else {
        return Ok(());
    };
    // The same changes are not reviewed twice.
    let key = format!("review_diff:{}", info.id);
    let hash = crate::prompt::sha256_hex(&diff);
    if shared.store.setting(&key)?.as_deref() == Some(hash.as_str()) {
        return Ok(());
    }
    shared.store.set_setting(&key, Some(&hash))?;
    let engine_label = session.target_label(&target)?.1;
    let child = shared
        .create_session(NewSession {
            group_id: None,
            project_path: info.project_path.clone(),
            agent_id: None,
            target: Some(target.clone()),
            parent: Some(session.clone()),
            kind: SessionKind::Subagent,
            parent_call_id: None,
            agent_type: Some(review_type(target)),
            workspace_id: None,
        })
        .await?;
    let shown: String = diff.chars().take(DIFF_CHARS).collect();
    let cut = if shown.len() < diff.len() {
        "\n[the rest of the diff was left out]"
    } else {
        ""
    };
    let prompt = format!(
        "{INSTRUCTIONS}\n\nThe task was: {}\n\n```diff\n{shown}{cut}\n```",
        info.title
    );
    let answer = child
        .run_to_end(
            prompt,
            Some("Review".into()),
            &CancellationToken::new(),
            None,
        )
        .await?;
    let (verdict, summary, comments) = parse(&answer);
    let cost_usd = shared
        .store
        .usage()?
        .iter()
        .filter(|r| r.session_id == child.id)
        .map(|r| r.cost_usd)
        .sum::<Option<f64>>();
    session.publish(Event::ReviewReady {
        review: Review {
            verdict,
            summary,
            comments,
            session_id: child.id.clone(),
            engine_label,
            cost_usd,
        },
    });
    Ok(())
}

/// The plan role takes a session while it is in plan mode, the code role after it.
pub(crate) async fn on_mode_change(
    shared: &Arc<Shared>,
    session: &Arc<Session>,
    mode: PermissionMode,
) -> Result<(), String> {
    let info = session.info();
    if info.kind != SessionKind::Main {
        return Ok(());
    }
    let (roles, _) = roles(&shared.store, Some(&info.project_path));
    // A running turn keeps its engine; the mode change itself stands.
    if session.is_busy() {
        return Ok(());
    }
    let target = match mode {
        PermissionMode::Plan => roles.plan,
        _ => roles.code.filter(|_| roles.plan.is_some()),
    };
    let Some(target) = target else {
        return Ok(());
    };
    match session.switch_engine(target, HandoffReason::Role).await {
        // Already there: nothing to do.
        Err(error) if error.contains("already runs") => Ok(()),
        other => other,
    }
}

/// Watches finished turns and reviews them. Started once with the core.
pub(crate) async fn run(shared: Arc<Shared>) {
    let mut events = shared.events.subscribe();
    loop {
        match events.recv().await {
            Ok((
                id,
                Event::TurnFinished {
                    reason: TurnEnd::Finished,
                    ..
                },
            )) => {
                let Ok(session) = shared.session(&id) else {
                    continue;
                };
                let shared = shared.clone();
                tokio::spawn(async move {
                    if let Err(error) = review(&shared, &session).await {
                        session.publish(Event::Error {
                            message: format!("The review did not run: {error}"),
                        });
                    }
                });
            }
            Ok(_) => {}
            Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
            Err(_) => return,
        }
    }
}

pub(crate) fn owner_matches(owner: Option<&str>, session_id: &str) -> bool {
    owner == Some(session_id)
}

pub(crate) fn add(
    draft: &mut henia_protocol::ReviewDraft,
    comment: henia_protocol::ReviewComment,
) -> Result<(), String> {
    if comment.comment.trim().is_empty() {
        return Err("Write a comment first.".into());
    }
    draft.comments.push(comment);
    Ok(())
}

pub(crate) fn remove(draft: &mut henia_protocol::ReviewDraft, id: &str) {
    draft.comments.retain(|comment| comment.id != id);
}

pub(crate) fn resolve(draft: &mut henia_protocol::ReviewDraft, id: &str, resolved: bool) {
    if let Some(comment) = draft.comments.iter_mut().find(|comment| comment.id == id) {
        comment.resolved = resolved;
    }
}

pub(crate) fn mark_submitted(draft: &mut henia_protocol::ReviewDraft) {
    for comment in &mut draft.comments {
        if !comment.submitted {
            comment.submitted = true;
        }
    }
}

pub(crate) fn compose_message(draft: &henia_protocol::ReviewDraft) -> Result<String, String> {
    let pending: Vec<_> = draft
        .comments
        .iter()
        .filter(|comment| !comment.submitted)
        .collect();
    if pending.is_empty() {
        return Err("There are no new review comments to send.".into());
    }
    let mut text = String::from("Please review and address these app feedback notes:\n");
    let mut files = Vec::new();
    for (i, comment) in pending.iter().enumerate() {
        let state = if comment.resolved { "resolved" } else { "open" };
        let rect = comment
            .rect
            .map(|r| format!("{:.0}, {:.0}, {:.0}, {:.0}", r.x, r.y, r.width, r.height))
            .unwrap_or_else(|| "none".into());
        let _ = std::fmt::Write::write_fmt(
            &mut text,
            format_args!(
            "\n{}. [review:{}] [{}] {}\nScreen: {} ({})\nPoint: {:.0}, {:.0}\nSelector: {}\nRect: {}\n",
                i + 1,
            comment.id,
                state,
                comment.comment.trim(),
                comment.title,
                comment.url,
                comment.x,
                comment.y,
                comment.selector.as_deref().unwrap_or("none"),
                rect,
            ),
        );
        if !files.contains(&comment.frame_path) {
            files.push(comment.frame_path.clone());
        }
    }
    text.push_str("\nAttached files:\n");
    for path in files {
        text.push_str("- ");
        text.push_str(&path);
        text.push('\n');
    }
    Ok(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_verdict_is_read_from_the_answer() {
        let (verdict, summary, comments) = parse(
            "VERDICT: changes\nSUMMARY: The parser misses empty input.\n- src/parse.rs:12 empty input panics\n- add a test\n",
        );
        assert_eq!(verdict, ReviewVerdict::Changes);
        assert_eq!(summary, "The parser misses empty input.");
        assert_eq!(comments.len(), 2);
        let (verdict, summary, comments) = parse("Looks fine to me.");
        assert_eq!(verdict, ReviewVerdict::Unclear);
        assert_eq!(summary, "Looks fine to me.");
        assert!(comments.is_empty());
        assert_eq!(parse("verdict: Approve").0, ReviewVerdict::Approve);
    }
}

#[cfg(test)]
mod point_review_tests {
    use super::*;
    use henia_protocol::{ReviewComment, ReviewDraft, UiRect};

    fn comment(id: &str) -> ReviewComment {
        ReviewComment {
            id: id.into(),
            frame_path: "C:/data/shot.png".into(),
            url: "http://localhost".into(),
            title: "Settings".into(),
            width: 800,
            height: 600,
            selector: Some("button \"Save\"".into()),
            rect: Some(UiRect {
                x: 20.0,
                y: 30.0,
                width: 80.0,
                height: 30.0,
            }),
            x: 42.0,
            y: 51.0,
            comment: format!("note {id}"),
            resolved: false,
            submitted: false,
        }
    }

    #[test]
    fn notes_accumulate_resolve_remove_and_submit_with_screenshots() {
        let mut draft = ReviewDraft::default();
        add(&mut draft, comment("one")).unwrap();
        add(&mut draft, comment("two")).unwrap();
        resolve(&mut draft, "one", true);
        let replayed: ReviewDraft =
            serde_json::from_str(&serde_json::to_string(&draft).unwrap()).unwrap();
        let message = compose_message(&replayed).unwrap();
        assert!(message.contains("[review:one] [resolved] note one"));
        assert!(message.contains("[open] note two"));
        assert!(message.contains("button \"Save\""));
        assert_eq!(message.matches("C:/data/shot.png").count(), 1);
        let mut replayed = replayed;
        remove(&mut replayed, "two");
        assert_eq!(replayed.comments.len(), 1);
    }

    #[test]
    fn only_the_opened_owner_can_review_the_app() {
        assert!(owner_matches(Some("session-a"), "session-a"));
        assert!(!owner_matches(Some("session-a"), "session-b"));
        assert!(!owner_matches(None, "session-a"));
    }
}
