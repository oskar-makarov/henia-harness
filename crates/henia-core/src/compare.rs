//! Comparing models: one question goes to two to four engines at once. A host session
//! holds them as read-only subagents, the answers come side by side with their cost and
//! time, and "Continue with this one" keeps the winner as a subsession to go on with.

use std::sync::Arc;
use std::time::Instant;

use henia_protocol::{
    AgentType, CompareEntry, CompareGroup, Event, PermissionMode, RunTarget, SessionKind,
    SessionState,
};
use tokio_util::sync::CancellationToken;

use crate::agent::Session;
use crate::app::{NewSession, Shared};
use crate::{lock, new_id, now_ms};

const GROUPS: &str = "compare_groups";
/// Groups kept; the oldest go first.
const KEEP: usize = 30;
static GROUPS_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

pub(crate) fn groups(shared: &Shared) -> Vec<CompareGroup> {
    shared
        .store
        .json_setting(GROUPS)
        .ok()
        .flatten()
        .unwrap_or_default()
}

/// Changes one group and stores it; the host session hears of it.
fn update(
    shared: &Arc<Shared>,
    id: &str,
    change: impl FnOnce(&mut CompareGroup),
) -> Option<CompareGroup> {
    let group = {
        let _guard = lock(&GROUPS_LOCK);
        let mut all = groups(shared);
        let group = all.iter_mut().find(|g| g.id == id)?;
        change(group);
        let group = group.clone();
        let _ = shared.store.set_json_setting(GROUPS, &all);
        group
    };
    if let Ok(host) = shared.session(&host_of(&group)) {
        host.publish(Event::CompareUpdated {
            group: group.clone(),
        });
    }
    Some(group)
}

fn host_of(group: &CompareGroup) -> String {
    group.id.split(':').next().unwrap_or_default().to_string()
}

fn answerer(target: RunTarget) -> AgentType {
    AgentType {
        name: "compare".into(),
        description: "Answers the question being compared.".into(),
        instructions: String::new(),
        target: Some(target),
        tools: None,
        read_only: true,
        builtin: true,
    }
}

pub(crate) async fn start(
    shared: &Arc<Shared>,
    project_path: String,
    prompt: String,
    targets: Vec<RunTarget>,
) -> Result<CompareGroup, String> {
    if !(2..=4).contains(&targets.len()) {
        return Err("Compare two to four engines.".into());
    }
    if prompt.trim().is_empty() {
        return Err("Write the question to compare.".into());
    }
    let host = shared
        .create_session(NewSession {
            group_id: None,
            project_path: project_path.clone(),
            agent_id: None,
            target: Some(targets[0].clone()),
            parent: None,
            kind: SessionKind::Main,
            parent_call_id: None,
            agent_type: None,
            workspace_id: None,
        })
        .await?;
    host.set_title(format!(
        "Compare: {}",
        prompt.chars().take(50).collect::<String>()
    ));
    let mut entries = Vec::new();
    let mut children = Vec::new();
    for target in targets {
        let label = host.target_label(&target)?.1;
        let child = shared
            .create_session(NewSession {
                group_id: None,
                project_path: project_path.clone(),
                agent_id: None,
                target: Some(target.clone()),
                parent: Some(host.clone()),
                kind: SessionKind::Subagent,
                parent_call_id: None,
                agent_type: Some(answerer(target)),
                workspace_id: None,
            })
            .await?;
        entries.push(CompareEntry {
            session_id: child.id.clone(),
            label: label.clone(),
            state: SessionState::Running,
            answer: String::new(),
            cost_usd: None,
            duration_ms: None,
            error: None,
        });
        children.push((child, label));
    }
    let group = CompareGroup {
        // The host's id first: events of the group go to the host.
        id: format!("{}:{}", host.id, new_id()),
        prompt: prompt.clone(),
        project_path,
        entries,
        picked: None,
        created_at: now_ms(),
    };
    {
        let _guard = lock(&GROUPS_LOCK);
        let mut all = groups(shared);
        all.push(group.clone());
        let start = all.len().saturating_sub(KEEP);
        all.drain(..start);
        shared.store.set_json_setting(GROUPS, &all)?;
    }
    for (child, label) in children {
        let shared = shared.clone();
        let (group_id, prompt) = (group.id.clone(), prompt.clone());
        tokio::spawn(async move {
            let started = Instant::now();
            let result = child
                .run_to_end(prompt, Some(label), &CancellationToken::new(), None)
                .await;
            let cost = shared
                .store
                .usage()
                .unwrap_or_default()
                .iter()
                .filter(|r| r.session_id == child.id)
                .map(|r| r.cost_usd)
                .sum::<Option<f64>>();
            let state = child.info().state;
            update(&shared, &group_id, |group| {
                if let Some(entry) = group.entries.iter_mut().find(|e| e.session_id == child.id) {
                    entry.state = state;
                    entry.cost_usd = cost;
                    entry.duration_ms = Some(started.elapsed().as_millis() as u64);
                    match result {
                        Ok(answer) => entry.answer = answer,
                        Err(error) => entry.error = Some(error),
                    }
                }
            });
        });
    }
    Ok(group)
}

/// Keeps one answer: its session becomes a subsession to go on with, the others stop.
pub(crate) fn pick(
    shared: &Arc<Shared>,
    group_id: &str,
    session_id: &str,
) -> Result<CompareGroup, String> {
    let group = groups(shared)
        .into_iter()
        .find(|g| g.id == group_id)
        .ok_or("This comparison no longer exists.")?;
    if !group.entries.iter().any(|e| e.session_id == session_id) {
        return Err("This answer is not part of the comparison.".into());
    }
    for entry in &group.entries {
        let session: Arc<Session> = shared.session(&entry.session_id)?;
        if entry.session_id == session_id {
            session.promote()?;
            // The winner may go on and change things, as the user's sessions do.
            session.set_permission_mode(PermissionMode::Ask)?;
        } else {
            session.stop();
        }
    }
    update(shared, group_id, |g| {
        g.picked = Some(session_id.to_string())
    })
    .ok_or_else(|| "This comparison no longer exists.".to_string())
}
