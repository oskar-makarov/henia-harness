//! Tasks: prompts that run later, once or on a schedule (an interval, cron times, or a
//! loop whose agent picks its next run). A task runs in one session or in a new session
//! per run, and has an ordered chain of engines: a run starts on the first one that is not
//! limited and goes on on the next at a limit, an empty balance or when an engine is
//! unavailable. Runs missed while the core was closed fold into one. A task of the kind
//! `Event` has no time: `events` says when it is due and what its run is about.

use std::sync::Arc;

use henia_protocol::{
    Event, NewSchedule, PermissionMode, RunTarget, Schedule, ScheduleKind, SwitchCause, TaskMode,
    TaskNotice, TaskOutcome, TaskRun, TaskSwitch, TurnEnd,
};
use serde_json::Value;

use crate::agent::Session;
use crate::app::{NewSession, Shared};
use crate::events::{self, Waiting};
use crate::store::Store;
use crate::{lock, new_id};

const KEY: &str = "schedules";
/// Repeating schedules an agent makes run at most this often.
pub const MIN_EVERY_MINUTES: u32 = 10;
/// The user's own tasks may run every minute.
const MIN_USER_MINUTES: u32 = 1;
const DEFAULT_LIFETIME_MS: u64 = 7 * 24 * 3_600_000;
const MAX_LIFETIME_MS: u64 = 30 * 24 * 3_600_000;
/// A self-paced loop waits a week at most.
const MAX_PACE_MINUTES: u32 = 7 * 24 * 60;
/// How often a due schedule of a busy session is looked at again.
const BUSY_RETRY_MS: u64 = 60_000;
/// Runs kept in a task's history.
const HISTORY: usize = 20;
const SUMMARY_CHARS: usize = 240;

/// A task's chain while one of its runs goes on: the engines in order, and the ones that
/// failed in this run (`provider:<id>` or `agent:<id>`, or a full target for a limit of
/// one model), so a run never goes back to them.
#[derive(Debug, Clone, Default)]
pub(crate) struct ChainRun {
    pub targets: Vec<RunTarget>,
    pub failed: Vec<String>,
}

/// `provider:<id>` or `agent:<id>`.
pub(crate) fn engine_key(target: &RunTarget) -> String {
    match target {
        RunTarget::Henia { provider_id, .. } => format!("provider:{provider_id}"),
        RunTarget::Agent { agent_id, .. } => format!("agent:{agent_id}"),
        RunTarget::Inherit => String::new(),
    }
}

/// The engine and its model, for a limit of one model.
pub(crate) fn target_key(target: &RunTarget) -> String {
    match target {
        RunTarget::Henia { provider_id, model } => format!("provider:{provider_id}/{model}"),
        other => engine_key(other),
    }
}

impl ChainRun {
    /// Notes the engine that just failed. A limit is of the model, an empty balance or
    /// an unavailable engine is of the whole provider or agent.
    pub fn fail(&mut self, current: &RunTarget, cause: SwitchCause) {
        let key = match cause {
            SwitchCause::Limit => target_key(current),
            _ => engine_key(current),
        };
        if !self.failed.contains(&key) {
            self.failed.push(key);
        }
    }

    /// The first engine of the chain that has not failed in this run and is not known to
    /// be limited, other than `current`.
    pub fn next(
        &self,
        current: Option<&RunTarget>,
        limited: impl Fn(&str) -> bool,
    ) -> Option<RunTarget> {
        self.targets
            .iter()
            .find(|target| {
                let failed = self.failed.contains(&engine_key(target))
                    || self.failed.contains(&target_key(target));
                let same = current.is_some_and(|c| same_engine(c, target));
                !failed && !same && !limited(&engine_key(target))
            })
            .cloned()
    }
}

/// Two targets run on the same engine and model. An agent's model is its own business.
pub(crate) fn same_engine(a: &RunTarget, b: &RunTarget) -> bool {
    match (a, b) {
        (RunTarget::Agent { agent_id: x, .. }, RunTarget::Agent { agent_id: y, .. }) => x == y,
        _ => a == b,
    }
}

/// The schedules as stored. Ones from before tasks had a kind get one: an interval
/// stays an interval, everything else ran once.
pub fn load(store: &Store) -> Vec<Schedule> {
    let raw: Vec<Value> = store.json_setting(KEY).ok().flatten().unwrap_or_default();
    raw.into_iter()
        .filter_map(|mut value| {
            migrate(&mut value);
            serde_json::from_value(value).ok()
        })
        .collect()
}

fn migrate(value: &mut Value) {
    if value.get("kind").is_some() {
        return;
    }
    let kind = match value["every_minutes"].as_u64() {
        Some(minutes) => serde_json::json!({ "type": "every", "minutes": minutes }),
        None => serde_json::json!({ "type": "once" }),
    };
    value["kind"] = kind;
}

pub(crate) fn save(store: &Store, schedules: &[Schedule]) -> Result<(), String> {
    store.set_json_setting(KEY, &schedules)
}

/// When a new or changed task runs first, and what it is.
struct Plan {
    kind: ScheduleKind,
    first: u64,
    expires_at: Option<u64>,
}

fn plan(new: &NewSchedule, created_by: &str, now: u64) -> Result<Plan, String> {
    let kind = new.kind.clone().unwrap_or(match new.every_minutes {
        Some(minutes) => ScheduleKind::Every { minutes },
        None => ScheduleKind::Once,
    });
    let agent = created_by == "agent";
    let min = if agent {
        MIN_EVERY_MINUTES
    } else {
        MIN_USER_MINUTES
    };
    let start = match (new.at, new.delay_minutes) {
        (Some(_), Some(_)) => return Err("Give either a time or a delay, not both.".into()),
        (Some(at), None) => Some(at),
        (None, Some(delay)) => Some(now + u64::from(delay) * 60_000),
        (None, None) => None,
    };
    let first = match &kind {
        ScheduleKind::Every { minutes } => {
            if *minutes < min {
                return Err(format!(
                    "A schedule may repeat every {min} minutes at the most often."
                ));
            }
            start.unwrap_or(now + u64::from(*minutes) * 60_000)
        }
        ScheduleKind::Cron { expr } => match start {
            Some(at) => at,
            None => crate::cron::next_local(expr, now)?,
        },
        ScheduleKind::SelfPaced {
            min_minutes,
            max_minutes,
        } => {
            if *min_minutes < min || min_minutes > max_minutes || *max_minutes > MAX_PACE_MINUTES {
                return Err(format!(
                    "A loop waits between {min} minutes and a week, the shorter bound first."
                ));
            }
            // A loop starts at once, as `/loop` does.
            start.unwrap_or(now)
        }
        ScheduleKind::Once => start.ok_or("Say when: a time, a delay or an interval.")?,
        ScheduleKind::Event { .. } if agent => {
            return Err("Only the user can make a task that events start.".into())
        }
        ScheduleKind::Event {
            on, max_per_hour, ..
        } => {
            if on.is_empty() {
                return Err("Choose at least one event.".into());
            }
            if !(1..=events::MAX_PER_HOUR).contains(max_per_hour) {
                return Err(format!(
                    "Events may start 1 to {} runs an hour.",
                    events::MAX_PER_HOUR
                ));
            }
            now
        }
    };
    if let ScheduleKind::Cron { expr } = &kind {
        let cron = crate::cron::Cron::parse(expr)?;
        // An agent's cron runs no more often than its intervals may.
        if agent && cron.shortest_gap_minutes() < min {
            return Err(format!(
                "A schedule may repeat every {min} minutes at the most often."
            ));
        }
    }
    let repeats = kind != ScheduleKind::Once;
    // An agent's repeating schedule always ends; the user's own task ends when told to.
    let expires_at = match (agent, repeats) {
        (true, true) => Some(
            new.expires_at
                .unwrap_or(now + DEFAULT_LIFETIME_MS)
                .min(now + MAX_LIFETIME_MS),
        ),
        _ => new.expires_at,
    };
    Ok(Plan {
        kind,
        first,
        expires_at,
    })
}

/// Whether the branch of an event task is a name git takes: it goes to GitHub as it is.
pub(crate) async fn check_event(new: &NewSchedule) -> Result<(), String> {
    match &new.kind {
        Some(ScheduleKind::Event {
            branch: Some(branch),
            ..
        }) if !crate::pull_request::watch::branch_fits(branch).await => {
            Err(format!("\"{branch}\" is not a name for a branch."))
        }
        _ => Ok(()),
    }
}

fn name_of(new: &NewSchedule) -> String {
    let name = new.name.as_deref().map(str::trim).unwrap_or_default();
    if !name.is_empty() {
        return name.chars().take(80).collect();
    }
    let first = new
        .prompt
        .lines()
        .find(|l| !l.trim().is_empty())
        .unwrap_or("");
    clip(first.trim(), 48)
}

fn clip(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    let head: String = text.chars().take(max).collect();
    format!("{}...", head.trim_end())
}

/// What the task needs besides its own fields: the project and permission mode of the
/// session it was made from.
pub struct Origin {
    pub project_path: String,
    pub permission_mode: Option<PermissionMode>,
}

/// Checks and stores a new task. `now` is the scheduler's clock.
pub fn create(
    store: &Store,
    new: NewSchedule,
    created_by: &str,
    now: u64,
    origin: Origin,
) -> Result<Schedule, String> {
    if new.prompt.trim().is_empty() {
        return Err("A schedule needs a prompt.".into());
    }
    let plan = plan(&new, created_by, now)?;
    let mode = new.mode.unwrap_or_default();
    let project_path = new.project_path.clone().unwrap_or(origin.project_path);
    if mode == TaskMode::NewSession && project_path.trim().is_empty() {
        return Err("A new session per run needs a project folder.".into());
    }
    if new.chain.contains(&RunTarget::Inherit) {
        return Err("Every engine of the chain must be a CLI agent or a model.".into());
    }
    let schedule = Schedule {
        id: new_id(),
        name: name_of(&new),
        session_id: new.session_id.clone(),
        prompt: new.prompt,
        next_run: plan.first,
        every_minutes: match plan.kind {
            ScheduleKind::Every { minutes } => Some(minutes),
            _ => None,
        },
        kind: plan.kind,
        max_runs: new.max_runs,
        expires_at: plan.expires_at,
        runs: 0,
        last_run: None,
        created_by: created_by.into(),
        mode,
        project_path,
        group_id: None,
        chain: new.chain,
        permission_mode: origin.permission_mode,
        paused: false,
        done: false,
        notify: new.notify.unwrap_or(true),
        history: Vec::new(),
        created_at: now,
        watch: None,
    };
    let event = matches!(schedule.kind, ScheduleKind::Event { .. });
    let schedule = Schedule {
        watch: event.then(Default::default),
        ..schedule
    };
    if event {
        events::reset(store, &schedule.id);
    }
    let mut schedules = load(store);
    schedules.push(schedule.clone());
    save(store, &schedules)?;
    Ok(schedule)
}

/// Changes a task: what, when, where and on which engines. Its runs and history stay;
/// the next run is planned again from now.
pub fn update(
    store: &Store,
    id: &str,
    new: NewSchedule,
    now: u64,
    origin: Origin,
) -> Result<Schedule, String> {
    if new.prompt.trim().is_empty() {
        return Err("A schedule needs a prompt.".into());
    }
    let mut schedules = load(store);
    let schedule = schedules
        .iter_mut()
        .find(|s| s.id == id)
        .ok_or("This schedule does not exist.")?;
    let plan = plan(&new, &schedule.created_by, now)?;
    let mode = new.mode.unwrap_or(schedule.mode);
    let project_path = new
        .project_path
        .clone()
        .filter(|p| !p.trim().is_empty())
        .unwrap_or(if origin.project_path.is_empty() {
            schedule.project_path.clone()
        } else {
            origin.project_path
        });
    if mode == TaskMode::NewSession && project_path.trim().is_empty() {
        return Err("A new session per run needs a project folder.".into());
    }
    schedule.name = name_of(&new);
    schedule.prompt = new.prompt;
    if !new.session_id.is_empty() {
        schedule.session_id = new.session_id;
    }
    schedule.every_minutes = match plan.kind {
        ScheduleKind::Every { minutes } => Some(minutes),
        _ => None,
    };
    let event = matches!(plan.kind, ScheduleKind::Event { .. });
    // Other events, or another project: what is there now is old news.
    let anew =
        event && (!same_watch(&schedule.kind, &plan.kind) || project_path != schedule.project_path);
    schedule.kind = plan.kind;
    schedule.next_run = plan.first;
    schedule.expires_at = plan.expires_at;
    schedule.max_runs = new.max_runs;
    schedule.mode = mode;
    schedule.project_path = project_path;
    schedule.chain = new.chain;
    if origin.permission_mode.is_some() {
        schedule.permission_mode = origin.permission_mode;
    }
    schedule.notify = new.notify.unwrap_or(schedule.notify);
    schedule.done = false;
    if anew || !event {
        schedule.watch = event.then(Default::default);
    }
    let changed = schedule.clone();
    if anew {
        events::reset(store, id);
    }
    save(store, &schedules)?;
    Ok(changed)
}

/// Two kinds that watch for the same: only the limit of runs differs.
fn same_watch(a: &ScheduleKind, b: &ScheduleKind) -> bool {
    match (a, b) {
        (
            ScheduleKind::Event { on, branch, .. },
            ScheduleKind::Event {
                on: other,
                branch: there,
                ..
            },
        ) => on == other && branch == there,
        _ => false,
    }
}

/// Pauses or resumes a task. A run missed while paused runs once on resuming; events that
/// happened meanwhile start nothing.
pub fn set_paused(store: &Store, id: &str, paused: bool) -> Result<Schedule, String> {
    let mut schedules = load(store);
    let schedule = schedules
        .iter_mut()
        .find(|s| s.id == id)
        .ok_or("This schedule does not exist.")?;
    schedule.paused = paused;
    if matches!(schedule.kind, ScheduleKind::Event { .. }) {
        events::reset(store, id);
        schedule.watch = Some(Default::default());
    }
    let changed = schedule.clone();
    save(store, &schedules)?;
    Ok(changed)
}

pub fn cancel(store: &Store, id: &str) -> Result<Schedule, String> {
    let mut schedules = load(store);
    let position = schedules
        .iter()
        .position(|s| s.id == id)
        .ok_or("This schedule does not exist.")?;
    let removed = schedules.remove(position);
    save(store, &schedules)?;
    Ok(removed)
}

/// Deleted sessions: a task that goes on in one of them goes with it; a task that makes a
/// new session per run only loses the link. Returns the removed and the changed tasks.
pub(crate) fn forget_sessions(
    store: &Store,
    ids: &std::collections::HashSet<String>,
) -> Result<(Vec<Schedule>, Vec<Schedule>), String> {
    let mut removed = Vec::new();
    let mut changed = Vec::new();
    let mut kept = Vec::new();
    for mut schedule in load(store) {
        if schedule.mode == TaskMode::Continue && ids.contains(&schedule.session_id) {
            removed.push(schedule);
            continue;
        }
        let linked = ids.contains(&schedule.session_id)
            || schedule.history.iter().any(|r| ids.contains(&r.session_id));
        if linked {
            if ids.contains(&schedule.session_id) {
                schedule.session_id.clear();
            }
            for run in schedule.history.iter_mut() {
                if ids.contains(&run.session_id) {
                    run.session_id.clear();
                }
            }
            changed.push(schedule.clone());
        }
        kept.push(schedule);
    }
    if !removed.is_empty() || !changed.is_empty() {
        save(store, &kept)?;
    }
    Ok((removed, changed))
}

/// Cancels a schedule only if it belongs to `session_id`. Anything else leaves the stored
/// list as it was.
pub fn cancel_for(store: &Store, id: &str, session_id: &str) -> Result<Schedule, String> {
    let mut schedules = load(store);
    let position = schedules
        .iter()
        .position(|s| s.id == id && s.session_id == session_id)
        .ok_or("This session has no schedule with that id.")?;
    let removed = schedules.remove(position);
    save(store, &schedules)?;
    Ok(removed)
}

/// After a run started at `now`: the next one, past `now` (missed runs fold into it), or
/// `None` when the task is over.
pub(crate) fn after_run(schedule: &Schedule, now: u64) -> Option<u64> {
    let next = match &schedule.kind {
        ScheduleKind::Every { minutes } => {
            let every = u64::from(*minutes).max(1) * 60_000;
            let missed = now.saturating_sub(schedule.next_run) / every + 1;
            schedule.next_run + missed * every
        }
        ScheduleKind::Cron { expr } => crate::cron::next_local(expr, now).ok()?,
        // Planned again when the run ends, from what the agent says.
        ScheduleKind::SelfPaced { max_minutes, .. } => now + u64::from(*max_minutes) * 60_000,
        ScheduleKind::Event { .. } => now,
        ScheduleKind::Once => return None,
    };
    let over = schedule.max_runs.is_some_and(|max| schedule.runs >= max)
        || schedule.expires_at.is_some_and(|end| next > end);
    (!over).then_some(next)
}

/// What a self-paced loop is told, after its prompt.
fn pace_note(min: u32, max: u32) -> String {
    format!(
        "\n\n(This prompt runs as a loop. When you are done, end your answer with one line \
         `Next run in: N minutes`, N between {min} and {max}: how long until checking again \
         is worth it.)"
    )
}

/// The delay the agent asked for, in minutes, clamped to the bounds. The last such line
/// counts.
pub(crate) fn asked_pace(text: &str, min: u32, max: u32) -> Option<u32> {
    let pattern =
        regex::Regex::new(r"(?i)next run in:?\s*(\d+)\s*(minutes?|mins?|m|hours?|h)?").ok()?;
    let found = pattern.captures_iter(text).last()?;
    let amount: u32 = found[1].parse().ok()?;
    let hours = found
        .get(2)
        .is_some_and(|unit| unit.as_str().to_lowercase().starts_with('h'));
    let minutes = if hours {
        amount.saturating_mul(60)
    } else {
        amount
    };
    Some(minutes.clamp(min, max))
}

/// Runs that were going on when the core stopped ended there: nothing will report their
/// end, so they are marked stopped instead of running for ever.
pub(crate) fn close_interrupted(store: &Store, now: u64) {
    let mut schedules = load(store);
    let mut changed = false;
    for run in schedules.iter_mut().flat_map(|s| s.history.iter_mut()) {
        if matches!(run.outcome, TaskOutcome::Running | TaskOutcome::NeedsUser) {
            run.outcome = TaskOutcome::Stopped;
            run.finished_at = Some(now);
            changed = true;
        }
    }
    if changed {
        let _ = save(store, &schedules);
    }
}

/// Runs due tasks, then sleeps until the next one or until tasks change.
pub(crate) async fn run(shared: Arc<Shared>) {
    {
        let _guard = lock(&shared.schedules_lock);
        close_interrupted(&shared.store, shared.clock.now_ms());
    }
    loop {
        let wake = due(&shared);
        tokio::select! {
            _ = shared.clock.sleep_until(wake) => {}
            _ = shared.schedules_changed.notified() => {}
        }
    }
}

/// Starts what is due and returns when to look again.
fn due(shared: &Arc<Shared>) -> u64 {
    // Creating and cancelling take the same lock, so nothing is lost in between.
    let _guard = lock(&shared.schedules_lock);
    let now = shared.clock.now_ms();
    let mut wake = now + 3_600_000;
    let mut schedules = load(&shared.store);
    let mut changed = false;
    let mut kept = Vec::new();
    for schedule in schedules.drain(..) {
        if schedule.done || schedule.paused || lock(&shared.firing).contains(&schedule.id) {
            kept.push(schedule);
            continue;
        }
        let event = matches!(schedule.kind, ScheduleKind::Event { .. });
        if schedule
            .expires_at
            .is_some_and(|end| now > end && (event || schedule.next_run > end))
        {
            events::dropped(shared, &schedule);
            notify(
                shared,
                &schedule.session_id,
                Event::ScheduleRemoved {
                    schedule_id: schedule.id,
                },
            );
            changed = true;
            continue;
        }
        let at = match event {
            false => schedule.next_run,
            true => match events::due(&shared.store, &schedule, now) {
                events::Due::Now => now,
                events::Due::At(at) => at,
                events::Due::Nothing => {
                    kept.push(schedule);
                    continue;
                }
            },
        };
        if at > now {
            wake = wake.min(at);
            kept.push(schedule);
            continue;
        }
        if schedule.mode == TaskMode::Continue {
            match shared.session(&schedule.session_id) {
                // The session is gone: so is its task, and the clients hear of it.
                Err(_) => {
                    events::dropped(shared, &schedule);
                    notify(
                        shared,
                        &schedule.session_id,
                        Event::ScheduleRemoved {
                            schedule_id: schedule.id,
                        },
                    );
                    changed = true;
                    continue;
                }
                // Busy: looked at again shortly, and when a turn ends.
                Ok(session) if session.is_busy() => {
                    wake = wake.min(now + BUSY_RETRY_MS);
                    kept.push(schedule);
                    continue;
                }
                // Archived or being deleted: it waits; a restore wakes the schedules and
                // the missed runs fold into one.
                Ok(session)
                    if session.info().archived_at.is_some()
                        || session.info().deleted_at.is_some() =>
                {
                    kept.push(schedule);
                    continue;
                }
                Ok(_) => {}
            }
        }
        lock(&shared.firing).insert(schedule.id.clone());
        let mut schedule = schedule;
        let taken = events::take(&shared.store, &mut schedule, now);
        changed |= !taken.is_empty();
        tokio::spawn(fire(shared.clone(), schedule.clone(), false, taken));
        kept.push(schedule);
    }
    if changed {
        let _ = save(&shared.store, &kept);
    }
    wake
}

/// Runs a task now, whatever its next time.
pub(crate) fn run_now(shared: &Arc<Shared>, id: &str) -> Result<(), String> {
    let _guard = lock(&shared.schedules_lock);
    let mut schedules = load(&shared.store);
    let schedule = schedules
        .iter_mut()
        .find(|s| s.id == id)
        .ok_or("This schedule does not exist.")?;
    if !lock(&shared.firing).insert(schedule.id.clone()) {
        return Err("This task is starting already.".into());
    }
    if schedule.mode == TaskMode::Continue {
        let busy = shared
            .session(&schedule.session_id)
            .map(|s| s.is_busy())
            .unwrap_or(false);
        if busy {
            lock(&shared.firing).remove(&schedule.id);
            return Err("The task's session is busy. Try again when its turn ends.".into());
        }
    }
    // With what waits, if anything does; otherwise the instruction alone.
    let taken = events::take(&shared.store, schedule, shared.clock.now_ms());
    let schedule = schedule.clone();
    if !taken.is_empty() {
        save(&shared.store, &schedules)?;
    }
    tokio::spawn(fire(shared.clone(), schedule, true, taken));
    Ok(())
}

/// Starts one run and records it.
async fn fire(shared: Arc<Shared>, schedule: Schedule, manual: bool, taken: Vec<Waiting>) {
    let started = start_run(&shared, &schedule, &taken).await;
    let happened = events::run_events(&taken);
    {
        let _guard = lock(&shared.schedules_lock);
        let now = shared.clock.now_ms();
        let mut schedules = load(&shared.store);
        if let Some(stored) = schedules.iter_mut().find(|s| s.id == schedule.id) {
            let ran = match &started {
                Ok(Started::Busy) => {
                    events::give_back(&shared.store, stored, taken);
                    false
                }
                Ok(Started::Run {
                    session_id,
                    engine_label,
                    group_id,
                    switches,
                }) => {
                    stored.session_id = session_id.clone();
                    if group_id.is_some() {
                        stored.group_id = group_id.clone();
                    }
                    push_run(
                        stored,
                        TaskRun {
                            started_at: now,
                            finished_at: None,
                            session_id: session_id.clone(),
                            engine_label: engine_label.clone(),
                            outcome: TaskOutcome::Running,
                            switches: switches.clone(),
                            summary: String::new(),
                            events: happened,
                        },
                    );
                    true
                }
                Err(error) => {
                    push_run(
                        stored,
                        TaskRun {
                            started_at: now,
                            finished_at: Some(now),
                            session_id: stored.session_id.clone(),
                            engine_label: String::new(),
                            outcome: TaskOutcome::Error,
                            switches: Vec::new(),
                            summary: clip(error, SUMMARY_CHARS),
                            events: happened,
                        },
                    );
                    true
                }
            };
            if !ran {
                let _ = save(&shared.store, &schedules);
            } else {
                stored.runs += 1;
                stored.last_run = Some(now);
                if !manual {
                    match after_run(stored, now) {
                        Some(next) => stored.next_run = next,
                        None => stored.done = true,
                    }
                }
                let updated = stored.clone();
                let _ = save(&shared.store, &schedules);
                notify(
                    &shared,
                    &updated.session_id,
                    Event::ScheduleUpdated {
                        schedule: updated.clone(),
                    },
                );
                if let Err(error) = &started {
                    task_notice(&shared, &updated, TaskOutcome::Error, error);
                }
            }
        }
        lock(&shared.firing).remove(&schedule.id);
    }
    // A busy session is looked at again by the next wake; anything else may be due now.
    if !matches!(started, Ok(Started::Busy)) {
        shared.schedules_changed.notify_one();
    }
}

fn push_run(schedule: &mut Schedule, run: TaskRun) {
    schedule.history.push(run);
    let extra = schedule.history.len().saturating_sub(HISTORY);
    schedule.history.drain(..extra);
}

enum Started {
    Run {
        session_id: String,
        engine_label: String,
        group_id: Option<String>,
        /// The way back to the first engine, made before the run began.
        switches: Vec<TaskSwitch>,
    },
    Busy,
}

/// The engine a run starts on: the first of the chain not known to be out, or the first at
/// all when every one is. An engine is out when a session hit its limit, or when what it
/// reported says so: a window used up until its reset, or an empty balance. That holds
/// after a restart too, so a run never starts on an engine that cannot take it. With the
/// target comes why the ones before it were passed over. `None` without a chain.
pub(crate) fn start_target(
    shared: &Arc<Shared>,
    chain: &[RunTarget],
    now: u64,
) -> Option<(RunTarget, Option<SwitchCause>)> {
    let panel = crate::meters::panel(shared, None).ok();
    let waits = lock(&shared.engine_waits).clone();
    let out = |target: &RunTarget| {
        let key = engine_key(target);
        let windows = panel
            .as_ref()
            .and_then(|p| p.engines.iter().find(|e| e.engine == key))
            .map(|e| e.windows.clone())
            .unwrap_or_default();
        crate::budget::out_until(&windows, waits.get(&key).copied(), now)
    };
    let mut cause = None;
    for target in chain {
        match out(target) {
            None => return Some((target.clone(), cause)),
            Some(until) if cause.is_none() => {
                cause = Some(if until >= crate::budget::NO_RESET {
                    SwitchCause::Balance
                } else {
                    SwitchCause::Limit
                });
            }
            Some(_) => {}
        }
    }
    chain.first().cloned().map(|t| (t, None))
}

/// The project group a new session per run goes to, made when missing.
fn group_for(shared: &Shared, schedule: &Schedule) -> Result<String, String> {
    let groups = crate::groups::list(&shared.store)?;
    if let Some(id) = &schedule.group_id {
        if groups.iter().any(|g| g.id == *id) {
            return Ok(id.clone());
        }
    }
    if let Some(group) = groups.iter().find(|g| g.name == schedule.name) {
        return Ok(group.id.clone());
    }
    Ok(crate::groups::create(&shared.store, &schedule.name)?.id)
}

fn local_time(at: u64) -> String {
    chrono::DateTime::from_timestamp_millis(at as i64)
        .map(|t| {
            t.with_timezone(&chrono::Local)
                .format("%d.%m %H:%M")
                .to_string()
        })
        .unwrap_or_default()
}

async fn start_run(
    shared: &Arc<Shared>,
    schedule: &Schedule,
    taken: &[Waiting],
) -> Result<Started, String> {
    let now = shared.clock.now_ms();
    let target = start_target(shared, &schedule.chain, now);
    let mut group_id = None;
    let mut switches = Vec::new();
    let session: Arc<Session> = match schedule.mode {
        TaskMode::Continue => {
            let session = shared.session(&schedule.session_id)?;
            if session.is_busy() {
                return Ok(Started::Busy);
            }
            // Back on the first engine once its limit has reset, or at once on the next
            // one when the engine the session is on is known to be out.
            if let Some((target, skipped)) = &target {
                let (_, from_label, current) = session.engine_now();
                let (reason, cause) = match skipped {
                    Some(cause) => (henia_protocol::HandoffReason::Chain, *cause),
                    None => (henia_protocol::HandoffReason::Return, SwitchCause::Return),
                };
                if !current.as_ref().is_some_and(|c| same_engine(c, target)) {
                    match session
                        .switch_engine_for(target.clone(), reason, Some(cause))
                        .await
                    {
                        Ok(()) => switches.push(TaskSwitch {
                            from_label,
                            to_label: session.engine_now().1,
                            cause,
                            at: now,
                        }),
                        Err(error) => session.publish(Event::Error { message: error }),
                    }
                }
            }
            session
        }
        TaskMode::NewSession => {
            let group = group_for(shared, schedule)?;
            let session = shared
                .create_session(NewSession {
                    project_path: schedule.project_path.clone(),
                    agent_id: None,
                    target: target.clone().map(|(t, _)| t),
                    parent: None,
                    kind: Default::default(),
                    parent_call_id: None,
                    agent_type: None,
                    workspace_id: None,
                    group_id: Some(group.clone()),
                })
                .await?;
            session.mark_task(&schedule.id);
            session.rename(format!("{}, {}", schedule.name, local_time(now)))?;
            if let Some(mode) = schedule.permission_mode {
                session.set_permission_mode(mode)?;
            }
            notify(
                shared,
                &session.id,
                Event::SessionUpdated {
                    session: session.info(),
                },
            );
            group_id = Some(group);
            session
        }
    };
    let text = match schedule.kind {
        ScheduleKind::SelfPaced {
            min_minutes,
            max_minutes,
        } => format!("{}{}", schedule.prompt, pace_note(min_minutes, max_minutes)),
        _ => events::message(&schedule.prompt, taken),
    };
    let chain = (!schedule.chain.is_empty()).then(|| ChainRun {
        targets: schedule.chain.clone(),
        failed: Vec::new(),
    });
    session.set_chain(chain);
    session.publish(Event::ScheduleFired {
        schedule_id: schedule.id.clone(),
    });
    match session.send_scheduled(text, &schedule.id) {
        Ok(true) => Ok(Started::Run {
            session_id: session.id.clone(),
            engine_label: session.engine_now().1,
            group_id,
            switches,
        }),
        Ok(false) => {
            session.set_chain(None);
            Ok(Started::Busy)
        }
        Err(error) => {
            session.set_chain(None);
            Err(error)
        }
    }
}

/// Changes the running entry of a task's history.
fn with_run(
    shared: &Shared,
    schedule_id: &str,
    session_id: &str,
    change: impl FnOnce(&mut Schedule, Option<usize>),
) -> Option<Schedule> {
    let _guard = lock(&shared.schedules_lock);
    let mut schedules = load(&shared.store);
    let schedule = schedules.iter_mut().find(|s| s.id == schedule_id)?;
    let index = schedule.history.iter().rposition(|r| {
        r.session_id == session_id
            && matches!(r.outcome, TaskOutcome::Running | TaskOutcome::NeedsUser)
    });
    change(schedule, index);
    let changed = schedule.clone();
    let _ = save(&shared.store, &schedules);
    notify(
        shared,
        &changed.session_id,
        Event::ScheduleUpdated {
            schedule: changed.clone(),
        },
    );
    Some(changed)
}

/// A run went on on another engine.
pub(crate) fn note_switch(
    shared: &Shared,
    schedule_id: &str,
    session_id: &str,
    switch: TaskSwitch,
) {
    with_run(shared, schedule_id, session_id, |schedule, index| {
        if let Some(run) = index.map(|i| &mut schedule.history[i]) {
            run.engine_label = switch.to_label.clone();
            run.switches.push(switch);
        }
    });
}

/// A run waits for the user: a question or a permission.
pub(crate) fn needs_user(shared: &Shared, schedule_id: &str, session_id: &str, text: &str) {
    let mut first = false;
    let changed = with_run(shared, schedule_id, session_id, |schedule, index| {
        if let Some(run) = index.map(|i| &mut schedule.history[i]) {
            first = run.outcome == TaskOutcome::Running;
            run.outcome = TaskOutcome::NeedsUser;
        }
    });
    if let (Some(schedule), true) = (changed, first) {
        task_notice(shared, &schedule, TaskOutcome::NeedsUser, text);
    }
}

/// A run's turn ended: its outcome goes to the history, a self-paced loop plans its next
/// run from what the agent said, and the user hears of a result.
pub(crate) fn run_ended(
    shared: &Shared,
    schedule_id: &str,
    session_id: &str,
    engine_label: &str,
    reason: TurnEnd,
    error: Option<&str>,
    answer: &str,
) {
    let now = shared.clock.now_ms();
    let outcome = match (reason, error) {
        (_, Some(_)) | (TurnEnd::Error, _) => TaskOutcome::Error,
        (TurnEnd::Stopped, _) => TaskOutcome::Stopped,
        (TurnEnd::Finished, _) => TaskOutcome::Finished,
    };
    let text = error.unwrap_or(answer).trim().to_string();
    let changed = with_run(shared, schedule_id, session_id, |schedule, index| {
        if let Some(run) = index.map(|i| &mut schedule.history[i]) {
            run.outcome = outcome;
            run.finished_at = Some(now);
            run.engine_label = engine_label.to_string();
            run.summary = clip(&text, SUMMARY_CHARS);
        }
        if let ScheduleKind::SelfPaced {
            min_minutes,
            max_minutes,
        } = schedule.kind
        {
            if !schedule.done {
                let minutes = asked_pace(answer, min_minutes, max_minutes).unwrap_or(max_minutes);
                let next = now + u64::from(minutes) * 60_000;
                if schedule.expires_at.is_some_and(|end| next > end) {
                    schedule.done = true;
                } else {
                    schedule.next_run = next;
                }
            }
        }
    });
    let Some(schedule) = changed else {
        return;
    };
    // An agent's one-off reminder is done with: it leaves the list.
    if schedule.done && schedule.created_by == "agent" {
        let _guard = lock(&shared.schedules_lock);
        let mut schedules = load(&shared.store);
        schedules.retain(|s| s.id != schedule.id);
        let _ = save(&shared.store, &schedules);
        notify(
            shared,
            &schedule.session_id,
            Event::ScheduleRemoved {
                schedule_id: schedule.id.clone(),
            },
        );
    }
    if outcome != TaskOutcome::Stopped {
        task_notice(shared, &schedule, outcome, &text);
    }
    shared.schedules_changed.notify_one();
}

pub(crate) fn task_notice(shared: &Shared, schedule: &Schedule, outcome: TaskOutcome, text: &str) {
    if !schedule.notify {
        return;
    }
    notify(
        shared,
        "",
        Event::TaskNotice {
            notice: TaskNotice {
                schedule_id: schedule.id.clone(),
                name: schedule.name.clone(),
                session_id: schedule.session_id.clone(),
                outcome,
                text: clip(text, SUMMARY_CHARS),
            },
        },
    );
}

pub(crate) fn notify(shared: &Shared, session_id: &str, event: Event) {
    let _ = shared.events.send((session_id.to_string(), event));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn new(at: Option<u64>, delay: Option<u32>, every: Option<u32>) -> NewSchedule {
        NewSchedule {
            session_id: "s".into(),
            prompt: "check".into(),
            at,
            delay_minutes: delay,
            every_minutes: every,
            ..Default::default()
        }
    }

    fn origin() -> Origin {
        Origin {
            project_path: "/p".into(),
            permission_mode: None,
        }
    }

    fn store() -> (tempfile::TempDir, Store) {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("t.db")).unwrap();
        (dir, store)
    }

    #[test]
    fn creation_rules() {
        let (_dir, store) = store();
        assert!(create(&store, new(None, None, None), "user", 0, origin()).is_err());
        assert!(
            create(&store, new(None, None, Some(5)), "agent", 0, origin())
                .unwrap_err()
                .contains("10 minutes")
        );
        assert!(create(&store, new(Some(1), Some(1), None), "user", 0, origin()).is_err());
        let once = create(&store, new(None, Some(30), None), "agent", 1000, origin()).unwrap();
        assert_eq!((once.next_run, once.expires_at), (1000 + 1_800_000, None));
        assert_eq!(once.kind, ScheduleKind::Once);
        // An agent's loop ends after a week; the user's own runs until told otherwise.
        let every = create(&store, new(None, None, Some(60)), "agent", 0, origin()).unwrap();
        assert_eq!(every.expires_at, Some(DEFAULT_LIFETIME_MS));
        let mine = create(&store, new(None, None, Some(5)), "user", 0, origin()).unwrap();
        assert_eq!((mine.expires_at, mine.name.as_str()), (None, "check"));
        assert_eq!(load(&store).len(), 3);
        cancel(&store, &once.id).unwrap();
        assert_eq!(load(&store).len(), 2);

        let cron = NewSchedule {
            kind: Some(ScheduleKind::Cron {
                expr: "0 9 * * 1-5".into(),
            }),
            ..new(None, None, None)
        };
        let task = create(&store, cron, "user", 0, origin()).unwrap();
        assert!(task.next_run > 0);
        let bad = NewSchedule {
            kind: Some(ScheduleKind::Cron {
                expr: "0 25 * * *".into(),
            }),
            ..new(None, None, None)
        };
        assert!(create(&store, bad, "user", 0, origin()).is_err());
        // An agent cannot get around the shortest interval with a cron line.
        for (expr, allowed) in [
            ("* * * * *", false),
            ("*/5 * * * *", false),
            ("*/10 * * * *", true),
            ("0 9 * * *", true),
        ] {
            let new = NewSchedule {
                kind: Some(ScheduleKind::Cron { expr: expr.into() }),
                ..new(None, None, None)
            };
            assert_eq!(
                create(&store, new, "agent", 0, origin()).is_ok(),
                allowed,
                "{expr}"
            );
        }
        let paced = NewSchedule {
            kind: Some(ScheduleKind::SelfPaced {
                min_minutes: 30,
                max_minutes: 10,
            }),
            ..new(None, None, None)
        };
        assert!(create(&store, paced, "user", 0, origin()).is_err());
        let fresh = NewSchedule {
            mode: Some(TaskMode::NewSession),
            ..new(None, Some(1), None)
        };
        let none = Origin {
            project_path: String::new(),
            permission_mode: None,
        };
        assert!(create(&store, fresh, "user", 0, none).is_err());
    }

    #[test]
    fn schedules_from_before_tasks_keep_working() {
        let (_dir, store) = store();
        let old = serde_json::json!([
            {"id":"a","session_id":"s","prompt":"every hour","next_run":5,"every_minutes":60,
             "max_runs":null,"expires_at":null,"runs":2,"last_run":4,"created_by":"user"},
            {"id":"b","session_id":"s","prompt":"once","next_run":9,"every_minutes":null,
             "max_runs":null,"expires_at":null,"runs":0,"last_run":null,"created_by":"agent"}
        ]);
        store.set_json_setting(KEY, &old).unwrap();
        let loaded = load(&store);
        assert_eq!(loaded.len(), 2);
        assert_eq!(loaded[0].kind, ScheduleKind::Every { minutes: 60 });
        assert_eq!((loaded[0].runs, loaded[0].mode), (2, TaskMode::Continue));
        assert!(loaded[0].notify && loaded[0].chain.is_empty());
        assert_eq!(loaded[1].kind, ScheduleKind::Once);
    }

    fn task(kind: ScheduleKind) -> Schedule {
        let (_dir, store) = store();
        let mut schedule = create(&store, new(None, Some(60), None), "user", 0, origin()).unwrap();
        schedule.kind = kind;
        schedule
    }

    #[test]
    fn missed_runs_fold_into_one() {
        let hour = 3_600_000;
        let schedule = Schedule {
            next_run: hour,
            expires_at: Some(100 * hour),
            runs: 1,
            ..task(ScheduleKind::Every { minutes: 60 })
        };
        // Five hours late: the next run is the first one after now, not five catch-ups.
        assert_eq!(after_run(&schedule, 6 * hour + 5), Some(7 * hour));
        let limited = Schedule {
            max_runs: Some(1),
            ..schedule.clone()
        };
        assert_eq!(after_run(&limited, 2 * hour), None);
        let ending = Schedule {
            expires_at: Some(hour),
            ..schedule.clone()
        };
        assert_eq!(after_run(&ending, hour), None);
        let once = Schedule {
            kind: ScheduleKind::Once,
            ..schedule.clone()
        };
        assert_eq!(after_run(&once, hour), None);
        // Cron: the next slot after now, however many were missed.
        let cron = Schedule {
            kind: ScheduleKind::Cron {
                expr: "0 * * * *".into(),
            },
            expires_at: None,
            ..schedule
        };
        let now = 1_800_000_000_000 + 17 * 60_000;
        let next = after_run(&cron, now).unwrap();
        assert!(next > now && next - now <= hour && next.is_multiple_of(60_000));
    }

    #[test]
    fn runs_cut_off_by_a_restart_are_marked_stopped() {
        let (_dir, store) = store();
        let mut task = create(&store, new(None, Some(5), None), "user", 0, origin()).unwrap();
        let run = |outcome| TaskRun {
            started_at: 1,
            finished_at: None,
            session_id: "s".into(),
            engine_label: "m".into(),
            outcome,
            switches: Vec::new(),
            summary: String::new(),
            events: Vec::new(),
        };
        task.history = vec![
            run(TaskOutcome::Finished),
            run(TaskOutcome::Running),
            run(TaskOutcome::NeedsUser),
        ];
        save(&store, &[task]).unwrap();
        close_interrupted(&store, 99);
        let history = &load(&store)[0].history;
        assert_eq!(history[0].outcome, TaskOutcome::Finished);
        assert!(history[1..]
            .iter()
            .all(|r| r.outcome == TaskOutcome::Stopped && r.finished_at == Some(99)));
    }

    #[test]
    fn a_loop_reads_its_next_run_from_the_answer() {
        assert_eq!(
            asked_pace("Done.\nNext run in: 45 minutes", 10, 120),
            Some(45)
        );
        assert_eq!(asked_pace("next run in 2 hours", 10, 600), Some(120));
        assert_eq!(
            asked_pace("Next run in: 1 minute", 10, 120),
            Some(10),
            "clamped"
        );
        assert_eq!(asked_pace("Next run in: 900", 10, 120), Some(120));
        assert_eq!(
            asked_pace("Next run in: 5 min ... Next run in: 30 min", 1, 60),
            Some(30),
            "the last one counts"
        );
        assert_eq!(asked_pace("nothing here", 10, 120), None);
        let paced = task(ScheduleKind::SelfPaced {
            min_minutes: 5,
            max_minutes: 30,
        });
        assert_eq!(after_run(&paced, 1000), Some(1000 + 30 * 60_000));
    }

    #[test]
    fn the_chain_skips_failed_and_limited_engines() {
        let h = |p: &str, m: &str| RunTarget::Henia {
            provider_id: p.into(),
            model: m.into(),
        };
        let codex = RunTarget::Agent {
            agent_id: "codex".into(),
            model: None,
        };
        let mut chain = ChainRun {
            targets: vec![codex.clone(), h("or", "x"), h("or", "y"), h("venice", "v")],
            failed: Vec::new(),
        };
        let free = |_: &str| false;
        chain.fail(&codex, SwitchCause::Limit);
        assert_eq!(chain.next(Some(&codex), free), Some(h("or", "x")));
        // A limit of one model leaves the provider's other model in the chain.
        chain.fail(&h("or", "x"), SwitchCause::Limit);
        assert_eq!(chain.next(Some(&h("or", "x")), free), Some(h("or", "y")));
        // No balance: the whole provider is out.
        chain.fail(&h("or", "y"), SwitchCause::Balance);
        assert_eq!(
            chain.next(Some(&h("or", "y")), free),
            Some(h("venice", "v"))
        );
        let limited = |engine: &str| engine == "provider:venice";
        assert_eq!(chain.next(Some(&h("or", "y")), limited), None);
        chain.fail(&h("venice", "v"), SwitchCause::Unavailable);
        assert_eq!(chain.next(None, free), None, "every engine failed");
    }
}
