//! The agent knows its budget: for the session's engine and its fallback chain, what the
//! subscription windows have used and when they reset, when they run out at this pace,
//! the balance or this month's spending, and what the session spent. All of it comes from
//! the limits panel and the usage records: what no engine reported stays unknown.
//!
//! The same report is a short line at the end of the system message of Henia's own
//! engine. Its numbers are rounded (shares to 5 %, times to a quarter hour, money to a
//! step that grows with the amount), so the line changes rarely and the provider's
//! prompt cache keeps serving the history before it.
//!
//! The user sets a budget in money or tokens and what happens near a limit, globally or
//! for one session. Near a limit or the budget the agent and the user are told once, as a
//! quiet line in the feed; before a request that goes over a hard budget the user is asked.

use std::sync::Arc;

use henia_protocol::{
    BudgetEngine, BudgetNotice, BudgetNoticeKind, BudgetPolicy, BudgetReport, Command, LimitWindow,
    LimitsPanel, NearLimitAction, ResponseData, RunTarget, UsageRecord,
};
use henia_provider::ToolDef;
use serde_json::json;

use crate::app::Shared;
use crate::schedule::engine_key;
use crate::store::Store;
use crate::{lock, new_id, usage};

pub const NAME: &str = "my_budget";
const POLICY: &str = "budget_policy";
/// `out_until` of an engine that is out with nothing saying when it comes back: an
/// empty balance.
pub const NO_RESET: u64 = 9_999_999_999_999;
const QUARTER_HOUR: u64 = 15 * 60_000;

fn policy_key(session_id: &str) -> String {
    format!("{POLICY}:{session_id}")
}

fn notices_key(session_id: &str) -> String {
    format!("budget_notices:{session_id}")
}

/// The rules for a session: its own, else the global ones, else the defaults. `true` when
/// the session has rules of its own.
pub fn policy(store: &Store, session_id: Option<&str>) -> (BudgetPolicy, bool) {
    if let Some(id) = session_id {
        if let Ok(Some(own)) = store.json_setting::<BudgetPolicy>(&policy_key(id)) {
            return (own, true);
        }
    }
    let global = store
        .json_setting(POLICY)
        .ok()
        .flatten()
        .unwrap_or_default();
    (global, false)
}

fn clean(mut policy: BudgetPolicy) -> Result<BudgetPolicy, String> {
    policy.max_usd = policy.max_usd.filter(|v| *v > 0.0);
    policy.max_tokens = policy.max_tokens.filter(|v| *v > 0);
    if policy.max_usd.is_some_and(|v| !v.is_finite()) {
        return Err("The budget must be a number.".into());
    }
    if !(10..=99).contains(&policy.near_percent) {
        return Err("\"Near\" must be between 10 and 99 percent.".into());
    }
    Ok(policy)
}

pub(crate) async fn run(shared: &Arc<Shared>, command: Command) -> Result<ResponseData, String> {
    match command {
        Command::GetBudget { session_id } => {
            let session = shared.session(&session_id)?;
            Ok(ResponseData::Budget {
                report: session_report(shared, &session)?,
            })
        }
        Command::GetBudgetPolicy { session_id } => {
            let (policy, own) = policy(&shared.store, session_id.as_deref());
            Ok(ResponseData::BudgetPolicy { policy, own })
        }
        Command::SetBudgetPolicy { session_id, policy } => {
            let key = session_id
                .as_deref()
                .map(policy_key)
                .unwrap_or_else(|| POLICY.into());
            match policy {
                Some(policy) => shared.store.set_json_setting(&key, &clean(policy)?)?,
                None if session_id.is_some() => shared.store.set_setting(&key, None)?,
                None => shared
                    .store
                    .set_json_setting(&key, &BudgetPolicy::default())?,
            }
            let (policy, own) = self::policy(&shared.store, session_id.as_deref());
            Ok(ResponseData::BudgetPolicy { policy, own })
        }
        _ => Err("Not a command about budgets.".into()),
    }
}

// ---------------------------------------------------------------------------------------
// The math

/// When an engine is known to be out until: a window used up, requests or tokens at zero,
/// a limit a session hit (`wait`), or an empty balance (`NO_RESET`). `None` when nothing
/// says it is out.
pub fn out_until(windows: &[LimitWindow], wait: Option<u64>, now: u64) -> Option<u64> {
    let mut until = wait.filter(|w| *w > now);
    for window in windows {
        let used_up = window.used_percent.is_some_and(|p| p >= 100.0)
            || (window.unit != "usd" && window.unit != "diem" && window.remaining == Some(0.0));
        let at = if window.name == "balance" {
            window
                .remaining
                .filter(|left| *left <= 0.0)
                .map(|_| NO_RESET)
        } else if used_up {
            window.resets_at.filter(|r| *r > now)
        } else {
            None
        };
        if let Some(at) = at {
            until = Some(until.map_or(at, |u| u.max(at)));
        }
    }
    until
}

/// The fullest window at or above `near_percent`.
pub fn near_window(windows: &[LimitWindow], near_percent: u32) -> Option<&LimitWindow> {
    windows
        .iter()
        .filter(|w| w.used_percent.is_some_and(|p| p >= f64::from(near_percent)))
        .max_by(|a, b| {
            a.used_percent
                .unwrap_or(0.0)
                .total_cmp(&b.used_percent.unwrap_or(0.0))
        })
}

/// How much of the budget is spent, in percent. `None` without a budget.
pub fn budget_share(policy: &BudgetPolicy, spent_usd: f64, tokens: u64) -> Option<f64> {
    let money = policy.max_usd.map(|max| 100.0 * spent_usd / max);
    let count = policy
        .max_tokens
        .map(|max| 100.0 * tokens as f64 / max as f64);
    match (money, count) {
        (Some(a), Some(b)) => Some(a.max(b)),
        (a, b) => a.or(b),
    }
}

/// A share rounded down to 5 %.
pub fn bucket_percent(percent: f64) -> u32 {
    ((percent.clamp(0.0, 100.0) / 5.0).floor() * 5.0) as u32
}

/// A time rounded down to a quarter hour.
pub fn bucket_time(at: u64) -> u64 {
    at - at % QUARTER_HOUR
}

/// Money rounded down to a step that grows with the amount.
pub fn bucket_usd(usd: f64) -> f64 {
    let step = match usd {
        u if u < 1.0 => 0.1,
        u if u < 10.0 => 0.5,
        u if u < 100.0 => 5.0,
        _ => 25.0,
    };
    (usd / step).floor() * step
}

fn time_text(at: u64, now: u64) -> String {
    if at >= NO_RESET {
        return "when the balance is topped up".into();
    }
    let format = if at.saturating_sub(now) < 20 * 3_600_000 {
        "%H:%M"
    } else {
        "%Y-%m-%d %H:%M"
    };
    chrono::DateTime::from_timestamp_millis(bucket_time(at) as i64)
        .map(|t| t.with_timezone(&chrono::Local).format(format).to_string())
        .unwrap_or_default()
}

fn money(usd: f64) -> String {
    format!("{:.2} USD", bucket_usd(usd))
}

fn window_text(window: &LimitWindow, now: u64) -> Option<String> {
    let mut text = match (window.used_percent, window.remaining) {
        _ if window.name == "balance" => format!(
            "balance {}",
            window
                .remaining
                .map(|r| if window.unit == "usd" {
                    money(r)
                } else {
                    format!("{r:.0} {}", window.unit)
                })
                .unwrap_or_default()
        ),
        (Some(used), _) => format!("{} window {}% used", window.name, bucket_percent(used)),
        (None, Some(left)) => format!("{} {:.0} {} left", window.name, left, window.unit),
        (None, None) => return None,
    };
    if let Some(reset) = window.resets_at.filter(|r| *r > now) {
        text.push_str(&format!(", resets {}", time_text(reset, now)));
    }
    if let Some(out) = window.runs_out_at.filter(|r| *r > now) {
        text.push_str(&format!(", at this pace runs out {}", time_text(out, now)));
    }
    Some(text)
}

fn engine_text(engine: &BudgetEngine, now: u64) -> String {
    let mut parts: Vec<String> = engine
        .windows
        .iter()
        .filter_map(|w| window_text(w, now))
        .collect();
    if engine.month_usd > 0.0 {
        let unknown = if engine.month_unknown {
            " and some unknown"
        } else {
            ""
        };
        parts.push(format!(
            "{} spent this month{unknown}",
            money(engine.month_usd)
        ));
    }
    if let Some(until) = engine.out_until.filter(|u| *u > now) {
        parts.push(format!("out until {}", time_text(until, now)));
    }
    if parts.is_empty() {
        format!("{}: reports no limits", engine.label)
    } else {
        format!("{}: {}", engine.label, parts.join("; "))
    }
}

/// The line for the system message, `None` while there is nothing real to say.
pub fn line(report: &BudgetReport, now: u64) -> Option<String> {
    let known = report
        .engines
        .iter()
        .any(|e| !e.windows.is_empty() || e.month_usd > 0.0 || e.out_until.is_some());
    let budget = report.policy.max_usd.is_some() || report.policy.max_tokens.is_some();
    if !known && !budget {
        return None;
    }
    let mut parts = Vec::new();
    if let Some(current) = report.engines.iter().find(|e| e.current) {
        parts.push(format!("Now on {}.", engine_text(current, now)));
    }
    let next: Vec<String> = report
        .engines
        .iter()
        .filter(|e| !e.current)
        .map(|e| engine_text(e, now))
        .collect();
    if !next.is_empty() {
        parts.push(format!("Fallback chain: {}.", next.join(" | ")));
    }
    let unknown = if report.spent_unknown {
        " and some of unknown cost"
    } else {
        ""
    };
    let spent = match (report.policy.max_usd, report.policy.max_tokens) {
        (Some(max), _) => format!(
            "This session spent {}{unknown} of its {} budget.",
            money(report.spent_usd),
            money(max)
        ),
        (None, Some(max)) => {
            // Thousands for a large budget, so the line changes rarely.
            let show = |n: u64| {
                if max >= 10_000 {
                    format!("{}k", n / 1000)
                } else {
                    n.to_string()
                }
            };
            format!(
                "This session used {} of its {} tokens.",
                show(report.tokens),
                show(max)
            )
        }
        (None, None) => format!("This session spent {}{unknown}.", money(report.spent_usd)),
    };
    parts.push(spent);
    if report.over {
        parts.push("The budget is spent: the user is asked before each further request.".into());
    } else if report.near {
        parts.push(
            match report.policy.near_limit {
                NearLimitAction::Notify => {
                    "A limit or the budget is near: keep steps small and say so if the task needs more."
                }
                NearLimitAction::Pause => {
                    "A limit is near: finish the current step and start no big work until the reset."
                }
                NearLimitAction::Cheap => {
                    "A limit is near: simple steps go to the cheap model; keep the rest short."
                }
                NearLimitAction::NextEngine => {
                    "A limit is near: the session moves to the next engine of its chain."
                }
            }
            .into(),
        );
    }
    parts.push(format!("Call `{NAME}` for details."));
    Some(format!("Budget: {}", parts.join(" ")))
}

// ---------------------------------------------------------------------------------------
// The report

/// The engines a session runs on, in order: its own, then its chain (a task run's), else
/// the engines the user set to go on with at a limit.
pub(crate) struct Engines {
    pub current: String,
    pub current_label: String,
    pub chain: Vec<RunTarget>,
}

pub(crate) fn report(
    shared: &Arc<Shared>,
    session_id: &str,
    engines: Engines,
    panel: &LimitsPanel,
    records: &[UsageRecord],
) -> BudgetReport {
    let now = shared.clock.now_ms();
    let store = &shared.store;
    let (policy, _) = policy(store, Some(session_id));
    let sessions = store.load_sessions().unwrap_or_default();
    let family = usage::subtree(&sessions, session_id);
    let mine = usage::totals(records.iter().filter(|r| family.contains(&r.session_id)));
    let tokens = mine.input_tokens + mine.output_tokens + mine.reasoning_tokens;
    let mut keys = vec![(engines.current.clone(), Some(engines.current_label.clone()))];
    for target in &engines.chain {
        let key = engine_key(target);
        if !key.is_empty() && !keys.iter().any(|(k, _)| *k == key) {
            keys.push((key, None));
        }
    }
    let waits = lock(&shared.engine_waits).clone();
    let month_start = month_start(now);
    let list: Vec<BudgetEngine> = keys
        .into_iter()
        .enumerate()
        .map(|(at, (key, label))| {
            let limits = panel.engines.iter().find(|e| e.engine == key);
            let windows = limits.map(|l| l.windows.clone()).unwrap_or_default();
            let month = usage::totals(
                records
                    .iter()
                    .filter(|r| r.engine == key && r.at >= month_start),
            );
            let label = label
                .or_else(|| limits.map(|l| l.label.clone()))
                .unwrap_or_else(|| {
                    key.split_once(':')
                        .map(|(_, id)| id)
                        .unwrap_or(&key)
                        .to_string()
                });
            BudgetEngine {
                out_until: out_until(&windows, waits.get(&key).copied(), now),
                engine: key,
                label,
                current: at == 0,
                windows,
                month_usd: month.cost_usd,
                month_unknown: month.unknown_cost_requests > 0,
            }
        })
        .collect();
    let share = budget_share(&policy, mine.cost_usd, tokens);
    let over = share.is_some_and(|s| s >= 100.0);
    let limit_near = list
        .first()
        .and_then(|e| near_window(&e.windows, policy.near_percent))
        .is_some();
    let near = limit_near || share.is_some_and(|s| s >= f64::from(policy.near_percent));
    let mut report = BudgetReport {
        session_id: session_id.to_string(),
        engines: list,
        spent_usd: mine.cost_usd,
        spent_unknown: mine.unknown_cost_requests > 0,
        tokens,
        policy,
        near,
        over,
        line: None,
    };
    report.line = line(&report, now);
    report
}

fn month_start(now: u64) -> u64 {
    use chrono::{Datelike, TimeZone};
    let Some(time) = chrono::DateTime::from_timestamp_millis(now as i64) else {
        return 0;
    };
    let local = time.with_timezone(&chrono::Local);
    chrono::Local
        .with_ymd_and_hms(local.year(), local.month(), 1, 0, 0, 0)
        .single()
        .map(|t| t.timestamp_millis() as u64)
        .unwrap_or(0)
}

pub(crate) fn session_report(
    shared: &Arc<Shared>,
    session: &crate::agent::Session,
) -> Result<BudgetReport, String> {
    let panel = crate::meters::panel(shared, None)?;
    let records = shared.store.usage()?;
    Ok(report(
        shared,
        &session.id,
        session.budget_engines(),
        &panel,
        &records,
    ))
}

// ---------------------------------------------------------------------------------------
// Notices

/// Notices not given yet for what the report shows: once per window and reset, and once
/// per budget. The ones returned are marked as given.
pub(crate) fn new_notices(store: &Store, report: &BudgetReport) -> Vec<BudgetNotice> {
    let key = notices_key(&report.session_id);
    let mut given: Vec<String> = store.json_setting(&key).ok().flatten().unwrap_or_default();
    let mut out = Vec::new();
    let policy = &report.policy;
    if let Some(current) = report.engines.first() {
        if let Some(window) = near_window(&current.windows, policy.near_percent) {
            let id = format!(
                "limit:{}:{}:{}",
                current.engine,
                window.name,
                window.resets_at.unwrap_or(0)
            );
            if !given.contains(&id) {
                given.push(id);
                out.push(BudgetNotice {
                    kind: BudgetNoticeKind::LimitNear,
                    id: new_id(),
                    engine_label: Some(current.label.clone()),
                    window: Some(window.name.clone()),
                    percent: window.used_percent.unwrap_or(0.0),
                    resets_at: window.resets_at,
                    budget_usd: None,
                    budget_tokens: None,
                    action: policy.near_limit,
                });
            }
        }
    }
    if let Some(share) = budget_share(policy, report.spent_usd, report.tokens) {
        let budget = format!(
            "{:?}:{:?}",
            policy.max_usd.map(|v| (v * 100.0) as u64),
            policy.max_tokens
        );
        let (kind, id) = if share >= 100.0 {
            (BudgetNoticeKind::BudgetReached, format!("reached:{budget}"))
        } else if share >= f64::from(policy.near_percent) {
            (BudgetNoticeKind::BudgetNear, format!("near:{budget}"))
        } else {
            (BudgetNoticeKind::BudgetNear, String::new())
        };
        if !id.is_empty() && !given.contains(&id) {
            given.push(id);
            out.push(BudgetNotice {
                kind,
                id: new_id(),
                engine_label: None,
                window: None,
                percent: share,
                resets_at: None,
                budget_usd: policy.max_usd,
                budget_tokens: policy.max_tokens,
                action: policy.near_limit,
            });
        }
    }
    if !out.is_empty() {
        let extra = given.len().saturating_sub(100);
        given.drain(..extra);
        let _ = store.set_json_setting(&key, &given);
    }
    out
}

/// The budget as words, for the question before going over it.
pub fn budget_text(policy: &BudgetPolicy) -> String {
    match (policy.max_usd, policy.max_tokens) {
        (Some(usd), Some(tokens)) => format!("{usd:.2} USD / {tokens} tokens"),
        (Some(usd), None) => format!("{usd:.2} USD"),
        (None, Some(tokens)) => format!("{tokens} tokens"),
        (None, None) => String::new(),
    }
}

// ---------------------------------------------------------------------------------------
// The tool

pub(crate) fn tool_def() -> ToolDef {
    ToolDef {
        name: NAME.into(),
        description: "What this session's engine and its fallback chain have left: subscription \
            windows used and when they reset, when they run out at this pace, the balance or \
            this month's spending where known, what this session spent, its budget and what \
            happens near a limit. Unknown values are left out. Use it before big work, and \
            plan the work to fit."
            .into(),
        parameters: json!({ "type": "object", "properties": {} }),
    }
}

/// The tool's answer: the report as readable lines.
pub fn tool_text(report: &BudgetReport, now: u64) -> String {
    let mut out = Vec::new();
    for engine in &report.engines {
        let role = if engine.current {
            "current engine"
        } else {
            "fallback"
        };
        out.push(format!("- {} ({role})", engine_text(engine, now)));
    }
    let unknown = if report.spent_unknown {
        " (some requests have no known cost)"
    } else {
        ""
    };
    out.push(format!(
        "- This session and its children: {:.2} USD{unknown}, {} tokens.",
        report.spent_usd, report.tokens
    ));
    let policy = &report.policy;
    let budget = budget_text(policy);
    out.push(if budget.is_empty() {
        "- No budget is set for this session.".into()
    } else {
        format!(
            "- Budget: {budget}; near from {}%; {}",
            policy.near_percent,
            if report.over {
                "spent."
            } else {
                "not reached."
            }
        )
    });
    out.push(format!(
        "- Near a limit: {}.",
        match policy.near_limit {
            NearLimitAction::Notify => "the user and you are told",
            NearLimitAction::Pause => "pause big work until the reset",
            NearLimitAction::Cheap => "simple steps go to the cheap model",
            NearLimitAction::NextEngine => "switch to the next engine of the chain",
        }
    ));
    out.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn window(name: &str, used: Option<f64>, resets_at: Option<u64>) -> LimitWindow {
        LimitWindow {
            name: name.into(),
            used_percent: used,
            remaining: None,
            limit: None,
            unit: "percent".into(),
            resets_at,
            runs_out_at: None,
        }
    }

    #[test]
    fn an_engine_is_out_when_a_window_is_used_up() {
        let now = 1_000;
        assert_eq!(
            out_until(&[window("5h", Some(60.0), Some(9_000))], None, now),
            None
        );
        assert_eq!(
            out_until(&[window("5h", Some(100.0), Some(9_000))], None, now),
            Some(9_000)
        );
        // A reset in the past says nothing.
        assert_eq!(
            out_until(&[window("5h", Some(100.0), Some(500))], None, now),
            None
        );
        // The later of a hit limit and a used window.
        assert_eq!(
            out_until(&[window("5h", Some(100.0), Some(9_000))], Some(20_000), now),
            Some(20_000)
        );
        let mut balance = window("balance", None, None);
        balance.unit = "usd".into();
        balance.remaining = Some(0.0);
        assert_eq!(out_until(&[balance.clone()], None, now), Some(NO_RESET));
        balance.remaining = Some(3.0);
        assert_eq!(out_until(&[balance], None, now), None);
    }

    #[test]
    fn rounding_keeps_the_line_still() {
        assert_eq!(bucket_percent(73.9), 70);
        assert_eq!(bucket_percent(75.0), 75);
        assert_eq!(bucket_time(QUARTER_HOUR * 3 + 59_000), QUARTER_HOUR * 3);
        assert!((bucket_usd(0.37) - 0.3).abs() < 1e-9);
        assert!((bucket_usd(4.7) - 4.5).abs() < 1e-9);
        assert!((bucket_usd(42.0) - 40.0).abs() < 1e-9);
    }

    #[test]
    fn the_budget_share_takes_the_fuller_of_money_and_tokens() {
        let policy = BudgetPolicy {
            max_usd: Some(2.0),
            max_tokens: Some(1_000),
            ..Default::default()
        };
        assert_eq!(budget_share(&policy, 1.0, 900), Some(90.0));
        assert_eq!(budget_share(&BudgetPolicy::default(), 1.0, 900), None);
    }

    #[test]
    fn the_near_window_is_the_fullest_one_past_the_line() {
        let windows = [
            window("5h", Some(85.0), None),
            window("7d", Some(92.0), None),
        ];
        assert_eq!(
            near_window(&windows, 80).map(|w| w.name.as_str()),
            Some("7d")
        );
        assert!(near_window(&windows, 95).is_none());
    }
}
