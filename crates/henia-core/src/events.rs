//! Tasks that events start: a failed check, a pull request, a remark, a local webhook.
//!
//! A task of the kind `Event` is a schedule like any other: the same sessions, engines,
//! permissions, history and pause. Only what makes it due differs. This module watches,
//! keeps what was seen already, and hands `schedule` what waits. Nobody is there when such
//! a run begins, so the text of an event is never a part of the instruction: it goes behind
//! it as data (`pull_request::event_message`).

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Weak};

use henia_protocol::{
    Event, EventSource, EventWatch, RunEvent, Schedule, ScheduleHook, ScheduleKind, TaskOutcome,
};
use serde::{Deserialize, Serialize};
use tokio_util::sync::CancellationToken;

use crate::app::Shared;
use crate::pull_request::watch::{self, Head, Look, Wanted};
use crate::store::Store;
use crate::{lock, new_id, schedule};

const KEY: &str = "schedule_events";
/// Between two questions to GitHub about one project.
const EVERY_MS: u64 = 3 * 60_000;
const RETRY_MS: u64 = 60_000;
const MAX_PAUSE_MS: u64 = 30 * 60_000;
/// A change to a task asks again at once, but not more often than this.
const NOW_MS: u64 = 4_000;
const HOUR_MS: u64 = 3_600_000;
pub(crate) const MAX_PER_HOUR: u32 = 30;
/// Events that wait for one run. All of them go into one message.
pub(crate) const MAX_WAITING: usize = 20;
/// Runs in a row on the agent's own failing commits, after the first failure.
const MAX_OWN: u32 = 2;
/// A failed check counts after this long, though others of the commit still run.
const LATE_MS: u64 = 20 * 60_000;
/// GitHub shows a comment a little later than its time.
const SLACK_MS: u64 = 10 * 60_000;
/// A push may follow the end of a turn.
const AFTER_RUN_MS: u64 = 2 * 60_000;
const MAX_SEEN: usize = 400;

#[derive(Default)]
pub struct Events {
    pub(crate) changed: tokio::sync::Notify,
    pub(crate) stop: CancellationToken,
}

/// Something that happened and waits for a run.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Waiting {
    pub source: Option<EventSource>,
    /// What it is about: a newer event about the same takes its place.
    pub key: String,
    pub title: String,
    pub url: Option<String>,
    pub data: String,
}

/// What the task has seen of GitHub.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct Seen {
    /// The last commit of each open pull request.
    heads: BTreeMap<u32, String>,
    newest: u32,
    /// Commits whose failure is known.
    failed: Vec<String>,
    /// Commits with a failure while other checks still run, and since when.
    late: BTreeMap<String, u64>,
    remarks: Vec<String>,
    /// The latest time of a remark, by GitHub's clock.
    remarked_at: u64,
    /// Failures in a row on the agent's own commits, by branch.
    own: BTreeMap<String, u32>,
    held: BTreeSet<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct State {
    /// Another one after every change of what is watched: an answer that was on its way
    /// then is not taken.
    stamp: String,
    /// `None` until GitHub answered once: what was there before starts nothing.
    seen: Option<Seen>,
    waiting: Vec<Waiting>,
    /// When events started runs, for the limit of an hour.
    started: Vec<u64>,
}

type States = BTreeMap<String, State>;

fn states(store: &Store) -> States {
    store.json_setting(KEY).ok().flatten().unwrap_or_default()
}

fn keep(store: &Store, states: &States) -> Result<(), String> {
    store.set_json_setting(KEY, states)
}

/// Forgets what was seen: the task starts over from what is there now. Under the lock of
/// the schedules, as everything here that reads and writes the state.
pub(crate) fn reset(store: &Store, id: &str) {
    let mut all = states(store);
    let fresh = State {
        stamp: new_id(),
        started: all.remove(id).map(|s| s.started).unwrap_or_default(),
        ..Default::default()
    };
    all.insert(id.to_string(), fresh);
    let _ = keep(store, &all);
}

/// The state of tasks that are gone goes too, with the secret of a webhook.
pub(crate) fn dropped(shared: &Shared, schedule: &Schedule) {
    let mut all = states(&shared.store);
    if all.remove(&schedule.id).is_some() {
        let _ = keep(&shared.store, &all);
    }
    if listens(schedule) {
        let _ = shared.secrets.set(&secret_key(&schedule.id), None);
    }
}

pub(crate) fn sources(schedule: &Schedule) -> &[EventSource] {
    match &schedule.kind {
        ScheduleKind::Event { on, .. } => on,
        _ => &[],
    }
}

fn listens(schedule: &Schedule) -> bool {
    sources(schedule).contains(&EventSource::Webhook)
}

fn asks_github(schedule: &Schedule) -> bool {
    sources(schedule).iter().any(|s| *s != EventSource::Webhook)
}

fn active(schedule: &Schedule, now: u64) -> bool {
    !schedule.paused && !schedule.done && schedule.expires_at.is_none_or(|end| now <= end)
}

/// Whether a run may start now.
#[derive(Debug, PartialEq)]
pub(crate) enum Due {
    Now,
    /// The runs of the hour are used up until then.
    At(u64),
    Nothing,
}

pub(crate) fn due(store: &Store, schedule: &Schedule, now: u64) -> Due {
    let ScheduleKind::Event { max_per_hour, .. } = schedule.kind else {
        return Due::Nothing;
    };
    let all = states(store);
    let Some(state) = all.get(&schedule.id).filter(|s| !s.waiting.is_empty()) else {
        return Due::Nothing;
    };
    let mut recent: Vec<u64> = state
        .started
        .iter()
        .copied()
        .filter(|at| at + HOUR_MS > now)
        .collect();
    recent.sort_unstable();
    match recent.len().checked_sub(max_per_hour.max(1) as usize) {
        Some(over) => Due::At(recent[over] + HOUR_MS),
        None => Due::Now,
    }
}

/// Takes what waits, before the run begins: a run that is cut off is not started again by
/// the same events.
pub(crate) fn take(store: &Store, schedule: &mut Schedule, now: u64) -> Vec<Waiting> {
    let mut all = states(store);
    let Some(state) = all.get_mut(&schedule.id) else {
        return Vec::new();
    };
    let taken = std::mem::take(&mut state.waiting);
    if !taken.is_empty() {
        state.started.retain(|at| at + HOUR_MS > now);
        state.started.push(now);
        let _ = keep(store, &all);
        note(schedule, |watch| watch.waiting = 0);
    }
    taken
}

/// The session turned out to be busy: the events wait on, and the run does not count.
pub(crate) fn give_back(store: &Store, schedule: &mut Schedule, taken: Vec<Waiting>) {
    let mut all = states(store);
    let Some(state) = all.get_mut(&schedule.id).filter(|_| !taken.is_empty()) else {
        return;
    };
    state.started.pop();
    let newer = std::mem::replace(&mut state.waiting, taken);
    for event in newer {
        add(&mut state.waiting, event);
    }
    let count = state.waiting.len() as u32;
    let _ = keep(store, &all);
    note(schedule, |watch| watch.waiting = count);
}

fn add(waiting: &mut Vec<Waiting>, event: Waiting) {
    waiting.retain(|w| w.key != event.key);
    waiting.push(event);
    let extra = waiting.len().saturating_sub(MAX_WAITING);
    waiting.drain(..extra);
}

fn note(schedule: &mut Schedule, change: impl FnOnce(&mut EventWatch)) -> bool {
    let before = schedule.watch.clone();
    change(schedule.watch.get_or_insert_default());
    schedule.watch != before
}

pub(crate) fn run_events(taken: &[Waiting]) -> Vec<RunEvent> {
    taken
        .iter()
        .filter_map(|w| {
            Some(RunEvent {
                source: w.source?,
                title: w.title.clone(),
                url: w.url.clone(),
            })
        })
        .collect()
}

/// The message of a run: the owner's instruction, then the events as data.
pub(crate) fn message(prompt: &str, taken: &[Waiting]) -> String {
    if taken.is_empty() {
        return prompt.to_string();
    }
    // Every event keeps its beginning, however long another one is.
    let share = 19_000 / taken.len();
    let parts: Vec<String> = taken
        .iter()
        .map(|w| {
            let what = match w.source {
                Some(EventSource::CiFailed) => "Checks failed",
                Some(EventSource::PullRequest) => "A pull request was opened or updated",
                Some(EventSource::ReviewComment) => "A remark on a pull request",
                _ => "A program on this computer sent",
            };
            let text = format!(
                "{what}: {}\n{}\n{}",
                w.title,
                w.url.as_deref().unwrap_or_default(),
                w.data
            );
            let short: String = text.chars().take(share).collect();
            match short.len() < text.len() {
                true => format!("{short}\n(cut)"),
                false => short,
            }
        })
        .collect();
    crate::pull_request::event_message(prompt, &parts.join("\n\n"))
}

/// Something new, before its logs are read.
#[derive(Debug, Clone)]
struct Found {
    event: Waiting,
    /// The commit whose failed checks are to be read.
    commit: Option<Head>,
}

/// What an answer adds to what was seen.
#[derive(Debug, Default)]
struct News {
    seen: Seen,
    found: Vec<Found>,
    /// Branches whose checks are green: a failure that still waits is settled.
    green: Vec<String>,
    /// Branches left alone from now on.
    held: Vec<String>,
}

fn news(before: Option<&Seen>, look: &Look, on: &[EventSource], now: u64) -> News {
    let first = before.is_none();
    let mut out = News {
        seen: before.cloned().unwrap_or_default(),
        ..Default::default()
    };
    let seen = &mut out.seen;
    let has = |source| on.contains(&source);

    if has(EventSource::CiFailed) {
        let mut heads: Vec<&Head> = look.pulls.iter().collect();
        // A branch with a pull request has the same commit: it is named by the request.
        heads.extend(
            look.branch
                .iter()
                .filter(|b| !look.pulls.iter().any(|p| p.oid == b.oid)),
        );
        seen.late
            .retain(|oid, _| heads.iter().any(|h| h.oid == *oid));
        for head in heads {
            if head.green {
                seen.own.remove(&head.branch);
                seen.held.remove(&head.branch);
                out.green.push(head.branch.clone());
            }
            if head.failed.is_empty() || seen.failed.contains(&head.oid) {
                continue;
            }
            let since = *seen.late.entry(head.oid.clone()).or_insert(now);
            if !head.ended && !first && now < since + LATE_MS {
                continue;
            }
            seen.late.remove(&head.oid);
            seen.failed.push(head.oid.clone());
            if first {
                continue;
            }
            // The circle "the agent pushed, the checks failed, the agent started".
            let row = match head.own {
                true => seen.own.get(&head.branch).copied().unwrap_or(0) + 1,
                false => 0,
            };
            seen.own.insert(head.branch.clone(), row);
            if row > MAX_OWN {
                if seen.held.insert(head.branch.clone()) {
                    out.held.push(head.branch.clone());
                }
                continue;
            }
            seen.held.remove(&head.branch);
            out.found.push(Found {
                event: Waiting {
                    source: Some(EventSource::CiFailed),
                    key: format!("ci:{}", head.branch),
                    title: head.title.clone(),
                    url: head.url.clone(),
                    data: format!("Branch: {}\nCommit: {}", head.branch, head.oid),
                },
                commit: Some(head.clone()),
            });
        }
        let extra = seen.failed.len().saturating_sub(MAX_SEEN);
        seen.failed.drain(..extra);
        // Merged and closed ones are forgotten.
        let there: BTreeSet<&str> = (look.pulls.iter().chain(&look.branch))
            .map(|h| h.branch.as_str())
            .collect();
        seen.own.retain(|branch, _| there.contains(branch.as_str()));
        seen.held.retain(|branch| there.contains(branch.as_str()));
    }

    if has(EventSource::PullRequest) {
        for head in &look.pulls {
            let Some(number) = head.number else { continue };
            let known = seen.heads.insert(number, head.oid.clone());
            let what = match &known {
                Some(oid) if *oid == head.oid => continue,
                Some(_) => "It has new commits.",
                None if number > seen.newest => "It is new.",
                // An old one that came back into the list: what changed is not known.
                None => continue,
            };
            // The agent's own push is no news to it.
            if first || head.own {
                continue;
            }
            out.found.push(Found {
                event: Waiting {
                    source: Some(EventSource::PullRequest),
                    key: format!("pr:{number}"),
                    title: head.title.clone(),
                    url: head.url.clone(),
                    data: format!("{what}\nBranch: {}\nCommit: {}", head.branch, head.oid),
                },
                commit: None,
            });
        }
        seen.newest = seen.newest.max(look.newest);
        while seen.heads.len() > MAX_SEEN {
            seen.heads.pop_first();
        }
    }

    if has(EventSource::ReviewComment) {
        let since = seen.remarked_at.saturating_sub(SLACK_MS);
        let mut remarks: Vec<_> = look.remarks.iter().collect();
        remarks.sort_by_key(|r| r.at);
        for remark in remarks {
            if seen.remarks.contains(&remark.id) {
                continue;
            }
            seen.remarks.push(remark.id.clone());
            seen.remarked_at = seen.remarked_at.max(remark.at);
            if first || remark.at < since {
                continue;
            }
            out.found.push(Found {
                event: Waiting {
                    source: Some(EventSource::ReviewComment),
                    key: format!("remark:{}", remark.id),
                    title: remark.title.clone(),
                    url: remark.url.clone(),
                    data: remark.text.clone(),
                },
                commit: None,
            });
        }
        let extra = seen.remarks.len().saturating_sub(MAX_SEEN * 5);
        seen.remarks.drain(..extra);
    }
    out
}

// ---------------------------------------------------------------------------------------
// Watching

/// A project and a branch that tasks watch, and how the last question went.
type Place = (String, Option<String>);

#[derive(Clone, Copy, Default)]
struct Asked {
    at: u64,
    failures: u32,
}

impl Asked {
    fn next(&self) -> u64 {
        let pause = match self.failures {
            0 => EVERY_MS,
            n => (RETRY_MS << (n - 1).min(5)).min(MAX_PAUSE_MS),
        };
        self.at + pause
    }
}

/// Watches until Henia closes.
pub(crate) async fn run(shared: Weak<Shared>) {
    let mut asked: HashMap<Place, Asked> = HashMap::new();
    let mut hook = None;
    let mut poked = true;
    loop {
        let Some(app) = shared.upgrade() else { return };
        let wake = pass(&app, &mut asked, &mut hook, poked).await;
        let (events, clock) = (app.events_watch.clone(), app.clock.clone());
        drop(app);
        poked = tokio::select! {
            _ = clock.sleep_until(wake) => false,
            _ = events.changed.notified() => true,
            _ = events.stop.cancelled() => return,
        };
    }
}

async fn pass(
    shared: &Arc<Shared>,
    asked: &mut HashMap<Place, Asked>,
    hook: &mut Option<crate::event_hook::Listening>,
    poked: bool,
) -> u64 {
    let now = shared.clock.now_ms();
    let mut wake = now + HOUR_MS;
    let (tasks, states) = {
        let _guard = lock(&shared.schedules_lock);
        (schedule::load(&shared.store), states(&shared.store))
    };
    if let Some(again) = crate::event_hook::keep_listening(
        shared,
        hook,
        tasks.iter().filter(|t| listens(t) && active(t, now)),
    )
    .await
    {
        wake = wake.min(now + again);
    }
    let mut places: BTreeMap<Place, Vec<&Schedule>> = BTreeMap::new();
    for task in tasks.iter().filter(|t| asks_github(t) && active(t, now)) {
        let ScheduleKind::Event { branch, .. } = &task.kind else {
            continue;
        };
        places
            .entry((task.project_path.clone(), branch.clone()))
            .or_default()
            .push(task);
    }
    asked.retain(|place, _| places.contains_key(place));
    for (place, watching) in places {
        let last = asked.get(&place).copied();
        let fresh = watching
            .iter()
            .any(|t| states.get(&t.id).is_none_or(|s| s.seen.is_none()));
        let next = match last {
            None => now,
            Some(last) if fresh && (poked || last.failures == 0) => {
                last.next().min(last.at + NOW_MS)
            }
            Some(last) => last.next(),
        };
        if next > now {
            wake = wake.min(next);
            continue;
        }
        let failed = !ask(shared, &place, &watching, &tasks).await;
        let state = Asked {
            at: shared.clock.now_ms(),
            failures: match failed {
                true => last.unwrap_or_default().failures + 1,
                false => 0,
            },
        };
        wake = wake.min(state.next());
        asked.insert(place, state);
    }
    wake
}

/// Asks about one place and gives every task its news. `false` when GitHub did not answer.
async fn ask(
    shared: &Arc<Shared>,
    place: &Place,
    watching: &[&Schedule],
    all: &[Schedule],
) -> bool {
    let project = PathBuf::from(&place.0);
    let wants = |source| watching.iter().any(|t| sources(t).contains(&source));
    let wanted = Wanted {
        commits: wants(EventSource::CiFailed),
        remarks: wants(EventSource::ReviewComment),
    };
    let now = shared.clock.now_ms();
    // Runs of every event task of the project: one task's push must not start another.
    let runs = all
        .iter()
        .filter(|t| t.project_path == place.0 && matches!(t.kind, ScheduleKind::Event { .. }))
        .flat_map(|t| &t.history)
        .map(|r| {
            // Git keeps whole seconds.
            let from = r.started_at.saturating_sub(1_000);
            (from, r.finished_at.unwrap_or(now) + AFTER_RUN_MS)
        })
        .collect();
    let stamps: HashMap<String, String> = {
        let _guard = lock(&shared.schedules_lock);
        let states = states(&shared.store);
        states.into_iter().map(|(id, s)| (id, s.stamp)).collect()
    };
    let answer = watch::look(shared, &project, place.1.as_deref(), wanted, runs).await;
    let look = match answer {
        Ok(look) => look,
        Err(refused) => {
            for task in watching {
                change(shared, &task.id, |schedule, _| {
                    note(schedule, |watch| {
                        watch.block = refused.block;
                        watch.error = refused.error.clone();
                    });
                });
            }
            return false;
        }
    };
    for task in watching {
        let stamp = stamps.get(&task.id).cloned().unwrap_or_default();
        tell(shared, &project, task, &stamp, &look).await;
    }
    true
}

/// Gives a task what is new in an answer.
async fn tell(shared: &Arc<Shared>, project: &Path, task: &Schedule, stamp: &str, look: &Look) {
    let now = shared.clock.now_ms();
    let before = {
        let _guard = lock(&shared.schedules_lock);
        states(&shared.store).remove(&task.id).unwrap_or_default()
    };
    if before.stamp != stamp {
        return;
    }
    let news = news(before.seen.as_ref(), look, sources(task), now);
    let mut events = Vec::new();
    for found in news.found {
        let mut event = found.event;
        if let Some(head) = &found.commit {
            let logs = watch::failures(shared, project, look, head).await;
            event.data = format!("{}\n\n{logs}", event.data);
        }
        event.title = watch::clean(shared, &event.title);
        event.data = watch::clean(shared, &event.data);
        events.push(event);
    }
    let (green, held, seen) = (news.green, news.held, news.seen);
    let changed = change(shared, &task.id, |schedule, state| {
        // Paused, changed or deleted while GitHub was asked.
        if state.stamp != stamp || !active(schedule, now) {
            return;
        }
        state
            .waiting
            .retain(|w| !green.iter().any(|b| w.key == format!("ci:{b}")));
        for event in events {
            add(&mut state.waiting, event);
        }
        let left = seen.held.iter().cloned().collect();
        state.seen = Some(seen);
        let count = state.waiting.len() as u32;
        note(schedule, |watch| {
            watch.ready = true;
            watch.block = None;
            watch.error = None;
            watch.held = left;
            watch.waiting = count;
        });
    });
    if let (Some(schedule), false) = (changed, held.is_empty()) {
        schedule::task_notice(
            shared,
            &schedule,
            TaskOutcome::NeedsUser,
            &format!(
                "The checks keep failing on {} after the agent's own commits. The task leaves it alone until they pass or someone else pushes.",
                held.join(", ")
            ),
        );
    }
    shared.schedules_changed.notify_one();
}

/// Changes a task and its state together; the clients hear when the task looks different.
fn change(
    shared: &Shared,
    id: &str,
    change: impl FnOnce(&mut Schedule, &mut State),
) -> Option<Schedule> {
    let _guard = lock(&shared.schedules_lock);
    let mut schedules = schedule::load(&shared.store);
    let task = schedules.iter_mut().find(|s| s.id == id)?;
    let mut all = states(&shared.store);
    let state = all.entry(id.to_string()).or_default();
    let (task_before, state_before) = (task.clone(), state.clone());
    change(task, state);
    let (task_after, state_changed) = (task.clone(), *state != state_before);
    if state_changed {
        keep(&shared.store, &all).ok()?;
    }
    if task_after != task_before {
        let _ = schedule::save(&shared.store, &schedules);
        schedule::notify(
            shared,
            &task_after.session_id,
            Event::ScheduleUpdated {
                schedule: task_after.clone(),
            },
        );
    }
    Some(task_after)
}

// ---------------------------------------------------------------------------------------
// The webhook's side

fn secret_key(id: &str) -> String {
    format!("schedule-hook:{id}")
}

pub(crate) fn secret(shared: &Shared, id: &str) -> Option<String> {
    shared.secrets.get(&secret_key(id))
}

/// The address and the secret of a task's webhook, made when there is none.
pub(crate) fn hook(shared: &Shared, id: &str, renew: bool) -> Result<ScheduleHook, String> {
    let task = schedule::load(&shared.store)
        .into_iter()
        .find(|s| s.id == id)
        .ok_or("This schedule does not exist.")?;
    if !listens(&task) {
        return Err("This task does not listen to a webhook.".into());
    }
    let secret = match secret(shared, id).filter(|_| !renew) {
        Some(secret) => secret,
        None => {
            // Two random UUIDs: 244 bits from the system generator.
            let secret = new_id() + &new_id();
            shared.secrets.set(&secret_key(id), Some(&secret))?;
            secret
        }
    };
    let port = crate::event_hook::port(&shared.store)?;
    Ok(ScheduleHook {
        url: format!("http://127.0.0.1:{port}/hook/{id}"),
        secret,
    })
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Called {
    Accepted,
    /// Paused, done, or no longer listening.
    Off,
    /// Too many calls wait already.
    Full,
}

/// A program called the task's address with the right secret.
pub(crate) fn called(shared: &Shared, id: &str, body: &[u8]) -> Called {
    let now = shared.clock.now_ms();
    let data = watch::clean(shared, &String::from_utf8_lossy(body));
    let mut result = Called::Off;
    change(shared, id, |schedule, state| {
        if !listens(schedule) || !active(schedule, now) {
            return;
        }
        if state.waiting.len() >= MAX_WAITING {
            result = Called::Full;
            return;
        }
        add(
            &mut state.waiting,
            Waiting {
                source: Some(EventSource::Webhook),
                key: format!("hook:{}", new_id()),
                data,
                ..Default::default()
            },
        );
        let count = state.waiting.len() as u32;
        note(schedule, |watch| watch.waiting = count);
        result = Called::Accepted;
    });
    if result == Called::Accepted {
        shared.schedules_changed.notify_one();
    }
    result
}

/// The listener could not open its port, or could again.
pub(crate) fn note_hook(shared: &Shared, id: &str, error: Option<String>) {
    change(shared, id, |schedule, _| {
        let only = !asks_github(schedule);
        note(schedule, |watch| {
            // A task that also asks GitHub shows GitHub's trouble when there is some.
            if error.is_some() || only {
                watch.error = error;
            }
            watch.ready |= only && watch.error.is_none();
        });
    });
}

#[cfg(test)]
#[path = "events_tests.rs"]
mod tests;
