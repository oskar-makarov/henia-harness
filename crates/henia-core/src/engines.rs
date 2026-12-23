//! Engines, limits and money: the settings and commands of the relay between engines,
//! roles, the subagent queue, the limits panel, comparing models and research.

use std::sync::Arc;

use henia_protocol::{
    Command, EngineSettings, EngineTarget, HandoffReason, ResponseData, Roles, RunTarget,
    SessionState,
};

use crate::agent::Session;
use crate::app::Shared;
use crate::delegate::parse_target;
use crate::lock;
use crate::store::Store;

const SETTINGS: &str = "engine_settings";
const ROLES: &str = "roles";

pub fn settings(store: &Store) -> EngineSettings {
    store
        .json_setting(SETTINGS)
        .ok()
        .flatten()
        .unwrap_or_default()
}

fn roles_key(project: Option<&str>) -> String {
    match project {
        Some(project) => format!("{ROLES}:{project}"),
        None => ROLES.into(),
    }
}

/// The project's roles, else the global ones. The flag tells whether the project has its own.
pub fn roles(store: &Store, project: Option<&str>) -> (Roles, bool) {
    let origin = project.and_then(crate::workspace::origin_of);
    if let Some(project) = origin.as_deref().or(project) {
        if let Ok(Some(own)) = store.json_setting(&roles_key(Some(project))) {
            return (own, true);
        }
    }
    let global = store
        .json_setting(&roles_key(None))
        .ok()
        .flatten()
        .unwrap_or_default();
    (global, false)
}

/// Every engine and model a session could go on with: enabled models of the providers
/// and the agents that can start.
pub(crate) fn targets(shared: &Arc<Shared>) -> Vec<RunTarget> {
    shared
        .target_choices()
        .iter()
        .filter_map(|text| parse_target(text).ok())
        .filter(|t| *t != RunTarget::Inherit)
        .collect()
}

/// `targets` with the names the user reads, as seen from a session.
pub(crate) fn targets_of(shared: &Arc<Shared>, session: &Session) -> Vec<EngineTarget> {
    let (current, _, _) = session.engine_now();
    let now = shared.clock.now_ms();
    let mut list = Vec::new();
    for target in targets(shared) {
        let Ok((engine, label)) = session.target_label(&target) else {
            continue;
        };
        let limited_until = lock(&shared.engine_waits)
            .get(&engine)
            .copied()
            .filter(|until| *until > now);
        let current = match (&target, session.info().model) {
            (RunTarget::Henia { model, .. }, Some(now)) => engine == current && *model == now,
            (RunTarget::Agent { .. }, _) => engine == current,
            _ => false,
        };
        list.push(EngineTarget {
            target,
            label,
            limited_until,
            current,
            author: false,
            reviewer: false,
        });
    }
    list
}

/// Whether a phone may put a session on this engine: only what `targets` offers, that is
/// an enabled model of a provider or an agent that can start. A model the user turned off
/// on the computer stays off for phones too.
pub(crate) fn phone_target_may(shared: &Arc<Shared>, target: &RunTarget) -> bool {
    targets(shared)
        .iter()
        .any(|offered| match (offered, target) {
            (RunTarget::Agent { agent_id: a, .. }, RunTarget::Agent { agent_id, .. }) => {
                a == agent_id
            }
            (offered, target) => offered == target,
        })
}

pub(crate) async fn run(shared: &Arc<Shared>, command: Command) -> Result<ResponseData, String> {
    let store = &shared.store;
    match command {
        Command::GetSubagentQueue => Ok(ResponseData::SubagentQueue {
            lanes: shared.pool.lanes(),
        }),
        Command::GetEngineSettings => Ok(ResponseData::EngineSettings {
            settings: settings(store),
        }),
        Command::SetEngineSettings { settings } => {
            if settings.relay_order.contains(&RunTarget::Inherit) {
                return Err("The relay order lists engines, not `inherit`.".into());
            }
            store.set_json_setting(SETTINGS, &settings)?;
            Ok(ResponseData::EngineSettings { settings })
        }
        Command::ListEngineTargets {
            session_id,
            evidence_id,
        } => {
            let session = shared.session(&session_id)?;
            let mut list = targets_of(shared, &session);
            if let Some(evidence_id) = evidence_id {
                crate::second_opinion::mark(shared, &session, &evidence_id, &mut list)?;
            }
            Ok(ResponseData::EngineTargets { targets: list })
        }
        Command::ContinueOn { session_id, target } => {
            let session = shared.session(&session_id)?;
            let reason = match session.info().state {
                SessionState::WaitingForLimit | SessionState::NeedsBalance => HandoffReason::Limit,
                _ => HandoffReason::Manual,
            };
            session.switch_engine(target, reason).await?;
            Ok(ResponseData::Ok)
        }
        Command::ReturnToEngine { session_id } => {
            shared.session(&session_id)?.return_to_engine().await?;
            Ok(ResponseData::Ok)
        }
        Command::GetRoles { project_path } => {
            let (roles, own) = roles(store, project_path.as_deref());
            Ok(ResponseData::Roles { roles, own })
        }
        Command::SetRoles {
            project_path,
            roles,
        } => {
            for target in [&roles.plan, &roles.code, &roles.review]
                .into_iter()
                .flatten()
            {
                if *target == RunTarget::Inherit {
                    return Err(
                        "A role names an engine; leave it empty to keep the session's own.".into(),
                    );
                }
            }
            store.set_json_setting(&roles_key(project_path.as_deref()), &roles)?;
            Ok(ResponseData::Roles {
                own: project_path.is_some(),
                roles,
            })
        }
        Command::GetLimitsPanel => Ok(ResponseData::LimitsPanel {
            panel: crate::meters::subscription_panel(shared).await?,
        }),
        Command::EstimateCost { session_id, text } => Ok(ResponseData::CostEstimate {
            estimate: shared.session(&session_id)?.cost_estimate(&text)?,
        }),
        Command::StartCompare {
            project_path,
            prompt,
            targets,
        } => Ok(ResponseData::CompareGroup {
            group: crate::compare::start(shared, project_path, prompt, targets).await?,
        }),
        Command::ListCompares => Ok(ResponseData::CompareGroups {
            groups: crate::compare::groups(shared),
        }),
        Command::PickCompare {
            group_id,
            session_id,
        } => Ok(ResponseData::CompareGroup {
            group: crate::compare::pick(shared, &group_id, &session_id)?,
        }),
        Command::StartResearch {
            project_path,
            question,
            max_sources,
            max_cost_usd,
            target,
        } => Ok(ResponseData::Session {
            session: Box::new(
                crate::research::start(
                    shared,
                    project_path,
                    question,
                    max_sources,
                    max_cost_usd,
                    target,
                )
                .await?,
            ),
        }),
        _ => Err("This command is not handled here.".into()),
    }
}
