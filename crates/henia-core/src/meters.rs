//! The limits panel: for every API and subscription, what is left (only where the engine
//! itself reports it), what was spent today, this week and this month, and when the limit
//! runs out at the current pace. Nothing here is guessed: a window without a reading is
//! left out, a forecast needs two readings of the same window.
//!
//! Sources:
//! - API providers: the rate limit and balance headers of each response.
//! - Claude Code through its ACP adapter: `usage_update` carries
//!   `_meta["_claude/rateLimit"]` with `utilization` and `resetsAt`.
//!   When absent, the panel reads Claude's subscription usage in this core's environment.
//! - Codex: its session files, `~/.codex/sessions/**/rollout-*.jsonl`, where every
//!   `token_count` event has `rate_limits.primary` and `.secondary` with `used_percent`,
//!   `window_minutes` and `resets_at` (Unix seconds).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use chrono::{DateTime, Datelike, Local};
use henia_protocol::{
    EngineKind, EngineLimits, LimitWindow, LimitsPanel, ProviderLimits, UsageRecord, UsageTotals,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::app::Shared;
use crate::store::Store;
use crate::usage;

/// Readings kept per engine, for the forecast.
const SAMPLES: usize = 60;
/// The two readings of a forecast must be at least this far apart: a pace measured over a
/// few seconds says nothing about the next hours.
const MIN_SPAN_MS: u64 = 10 * 60_000;

/// One reading of one window.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Sample {
    pub at: u64,
    /// What is used (a share) or what is left (an amount), see `rising`.
    pub value: f64,
    pub resets_at: Option<u64>,
}

/// When `samples` reach `end` at their pace: the last two readings of the same window
/// that moved. `rising` for a used share going to 100, else an amount going to 0.
pub fn forecast(samples: &[Sample], rising: bool, end: f64) -> Option<u64> {
    let last = samples.last()?;
    let first = samples
        .iter()
        .rev()
        .skip(1)
        .take_while(|s| s.resets_at == last.resets_at)
        .find(|s| s.value != last.value && s.at + MIN_SPAN_MS <= last.at)?;
    let moved = if rising {
        last.value - first.value
    } else {
        first.value - last.value
    };
    if moved <= 0.0 {
        return None;
    }
    let rate = moved / (last.at - first.at) as f64;
    let left = if rising {
        end - last.value
    } else {
        last.value - end
    };
    let at = last.at + (left.max(0.0) / rate) as u64;
    // Running out after the reset is not running out.
    match last.resets_at {
        Some(reset) if at >= reset => None,
        _ => Some(at),
    }
}

fn samples_key(engine: &str, window: &str) -> String {
    format!("limit_samples:{engine}:{window}")
}

/// Adds a reading unless it repeats the last one.
fn note(store: &Store, engine: &str, window: &str, sample: Sample) -> Vec<Sample> {
    let key = samples_key(engine, window);
    let mut samples: Vec<Sample> = store.json_setting(&key).ok().flatten().unwrap_or_default();
    let repeat = samples
        .last()
        .is_some_and(|s| s.value == sample.value && s.resets_at == sample.resets_at);
    if !repeat {
        samples.push(sample);
        let start = samples.len().saturating_sub(SAMPLES);
        samples.drain(..start);
        let _ = store.set_json_setting(&key, &samples);
    }
    samples
}

/// A provider's headers arrived: kept for the forecast.
pub(crate) fn note_provider(store: &Store, limits: &ProviderLimits) {
    let engine = format!("provider:{}", limits.provider_id);
    let add = |window: &str, value: Option<f64>| {
        if let Some(value) = value {
            note(
                store,
                &engine,
                window,
                Sample {
                    at: limits.updated_at,
                    value,
                    resets_at: None,
                },
            );
        }
    };
    add("requests", limits.requests_remaining.map(|v| v as f64));
    add("tokens", limits.tokens_remaining.map(|v| v as f64));
    add("balance", limits.balance_usd);
}

fn seconds_or_ms(value: &Value) -> Option<u64> {
    let n = value.as_f64()?;
    Some(if n > 1e12 {
        n as u64
    } else {
        (n * 1000.0) as u64
    })
}

/// Claude Code's rate limit from an ACP `usage_update`, when the adapter sends one.
pub(crate) fn note_agent_meta(store: &Store, agent_id: &str, update: &Value, now: u64) {
    let info = &update["_meta"]["_claude/rateLimit"];
    let Some(utilization) = info["utilization"].as_f64() else {
        return;
    };
    // A share from 0 to 1, or already a percentage.
    let percent = if utilization <= 1.0 {
        utilization * 100.0
    } else {
        utilization
    };
    let window = claude_window(info["rateLimitType"].as_str().unwrap_or("plan"));
    note(
        store,
        &format!("agent:{agent_id}"),
        &window,
        Sample {
            at: now,
            value: percent,
            resets_at: seconds_or_ms(&info["resetsAt"]),
        },
    );
    // Claude Code reports one window at a time (the 5 hour one, the week, the week of one
    // model): every window it named is kept, not only the last.
    let mut windows = agent_windows(store, &format!("agent:{agent_id}"));
    if !windows.contains(&window) {
        windows.push(window);
        let _ = store.set_json_setting(&format!("limit_windows:agent:{agent_id}"), &windows);
    }
}

/// Claude Code's `rateLimitType` as a window name the panel knows: `5h`, `7d`, or `7d:Model`
/// for the week of one model family (`seven_day_opus`, `seven_day_sonnet`, ...).
fn claude_window(kind: &str) -> String {
    match kind {
        "five_hour" => "5h".into(),
        "seven_day" => "7d".into(),
        _ => match kind.strip_prefix("seven_day_") {
            Some(model) if !model.is_empty() => {
                let mut name = model.replace('_', " ");
                if let Some(first) = name.get(..1) {
                    name = first.to_uppercase() + &name[1..];
                }
                format!("7d:{name}")
            }
            _ => kind.to_string(),
        },
    }
}

/// The windows an agent reported, in the order they first came. Reads the single name an
/// earlier version kept, too.
fn agent_windows(store: &Store, engine: &str) -> Vec<String> {
    let key = format!("limit_windows:{engine}");
    if let Ok(Some(list)) = store.json_setting::<Vec<String>>(&key) {
        return list;
    }
    store
        .setting(&key)
        .ok()
        .flatten()
        .map(|one| vec![one])
        .unwrap_or_default()
}

const CLAUDE_USAGE: &str = "claude_subscription_usage";

#[derive(Serialize, Deserialize)]
struct ClaudeUsage {
    windows: Vec<LimitWindow>,
    read_at: u64,
}

fn is_claude(id: &str) -> bool {
    matches!(id, "claude-acp" | "claude-code")
}

/// Unlike ACP utilization (a share), the usage endpoint reports percentages, even 0.5.
fn claude_usage(value: &Value, now: u64) -> Vec<LimitWindow> {
    let Some(fields) = value.as_object() else {
        return Vec::new();
    };
    fields
        .iter()
        .filter_map(|(kind, info)| {
            if kind != "five_hour" && kind != "seven_day" && !kind.starts_with("seven_day_") {
                return None;
            }
            let used = info["utilization"]
                .as_f64()
                .filter(|v| v.is_finite() && (0.0..=100.0).contains(v))?;
            let resets_at = match &info["resets_at"] {
                Value::Null => None,
                Value::String(text) => Some(
                    u64::try_from(DateTime::parse_from_rfc3339(text).ok()?.timestamp_millis())
                        .ok()?,
                ),
                _ => return None,
            };
            if resets_at.is_some_and(|r| r <= now) {
                return None;
            }
            Some(LimitWindow {
                name: claude_window(kind),
                used_percent: Some(used),
                remaining: None,
                limit: None,
                unit: "percent".into(),
                resets_at,
                runs_out_at: None,
            })
        })
        .collect()
}

fn claude_token(config: &Path, now: u64) -> Option<String> {
    let value: Value =
        serde_json::from_slice(&std::fs::read(config.join(".credentials.json")).ok()?).ok()?;
    let oauth = &value["claudeAiOauth"];
    if oauth["expiresAt"].as_u64().is_some_and(|at| at <= now) {
        return None;
    }
    oauth["accessToken"]
        .as_str()
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

async fn fetch_claude_usage(url: &str, token: &str, now: u64) -> Option<ClaudeUsage> {
    // Never log the request, credentials or response body, and never refresh credentials.
    let response = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(5))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .ok()?
        .get(url)
        .bearer_auth(token)
        .header("anthropic-beta", "oauth-2025-04-20")
        .send()
        .await
        .ok()?
        .error_for_status()
        .ok()?;
    let windows = claude_usage(&response.json::<Value>().await.ok()?, now);
    (!windows.is_empty()).then_some(ClaudeUsage {
        windows,
        read_at: now,
    })
}

/// Only a panel request may query the account. Budget/scheduler reads stay local.
pub(crate) async fn subscription_panel(shared: &Arc<Shared>) -> Result<LimitsPanel, String> {
    let current = panel(shared, None)?;
    if !current
        .engines
        .iter()
        .any(|e| e.windows.is_empty() && e.engine.strip_prefix("agent:").is_some_and(is_claude))
    {
        return Ok(current);
    }
    let now = shared.clock.now_ms();
    let checked: Option<u64> = shared.store.json_setting("claude_usage_checked_at")?;
    if checked.is_some_and(|at| now.saturating_sub(at) < 60_000) {
        return Ok(current);
    }
    shared
        .store
        .set_json_setting("claude_usage_checked_at", &now)?;
    let token = std::env::var("CLAUDE_CODE_OAUTH_TOKEN")
        .ok()
        .filter(|s| !s.is_empty())
        .or_else(|| {
            let config = std::env::var_os("CLAUDE_CONFIG_DIR")
                .map(PathBuf::from)
                .or_else(|| dirs::home_dir().map(|h| h.join(".claude")))?;
            claude_token(&config, now)
        });
    if let Some(token) = token {
        if let Some(usage) =
            fetch_claude_usage("https://api.anthropic.com/api/oauth/usage", &token, now).await
        {
            shared.store.set_json_setting(CLAUDE_USAGE, &usage)?;
        }
    }
    panel(shared, None)
}

/// The newest Codex session file under `root` (`~/.codex/sessions`).
fn newest_rollout(root: &Path) -> Option<PathBuf> {
    let mut newest: Option<(std::time::SystemTime, PathBuf)> = None;
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else if path
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with("rollout-") && n.ends_with(".jsonl"))
            {
                let modified = entry.metadata().and_then(|m| m.modified()).ok();
                if let Some(modified) = modified {
                    if newest.as_ref().is_none_or(|(t, _)| modified > *t) {
                        newest = Some((modified, path));
                    }
                }
            }
        }
    }
    newest.map(|(_, path)| path)
}

/// Codex's windows from its newest session file, with a forecast from the readings in it.
pub fn codex_windows(root: &Path) -> Option<(Vec<LimitWindow>, u64)> {
    let file = newest_rollout(root)?;
    codex_windows_file(&file, crate::now_ms())
}

fn codex_windows_for(root: &Path, conversation: &str, now: u64) -> Option<(Vec<LimitWindow>, u64)> {
    codex_windows_file(&codex_rollout(root, conversation)?, now)
}

fn codex_windows_file(file: &Path, now: u64) -> Option<(Vec<LimitWindow>, u64)> {
    let text = std::fs::read_to_string(file).ok()?;
    let mut series: HashMap<&'static str, (Vec<Sample>, Option<u64>)> = HashMap::new();
    let mut read_at = 0;
    for line in text.lines().filter(|l| l.contains("\"rate_limits\"")) {
        let Ok(value) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        let limits = &value["payload"]["rate_limits"];
        if !limits.is_object() {
            continue;
        }
        let at = value["timestamp"]
            .as_str()
            .and_then(|t| DateTime::parse_from_rfc3339(t).ok())
            .map(|t| t.timestamp_millis() as u64)
            .unwrap_or(0);
        read_at = read_at.max(at);
        for name in ["primary", "secondary"] {
            let window = &limits[name];
            let Some(used) = window["used_percent"].as_f64() else {
                continue;
            };
            let entry = series.entry(name).or_default();
            entry.0.push(Sample {
                at,
                value: used,
                resets_at: seconds_or_ms(&window["resets_at"]),
            });
            entry.1 = window["window_minutes"].as_u64();
        }
    }
    let mut windows = Vec::new();
    for name in ["primary", "secondary"] {
        let Some((samples, minutes)) = series.get(name) else {
            continue;
        };
        let last = samples.last()?;
        if last.resets_at.is_some_and(|reset| reset <= now) {
            continue;
        }
        windows.push(LimitWindow {
            name: window_name(*minutes, name),
            used_percent: Some(last.value),
            remaining: None,
            limit: None,
            unit: "percent".into(),
            resets_at: last.resets_at,
            runs_out_at: forecast(samples, true, 100.0),
        });
    }
    (!windows.is_empty()).then_some((windows, read_at))
}

/// One Codex turn as its session file counts it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct CodexTurn {
    pub input: u64,
    pub output: u64,
    pub reasoning: u64,
    pub cached: u64,
    /// The model's context window, when the file says.
    pub window: Option<u64>,
}

/// The session file of one Codex conversation: its id is in the file name.
pub fn codex_rollout(root: &Path, conversation: &str) -> Option<PathBuf> {
    if conversation.is_empty() {
        return None;
    }
    let mut stack = vec![root.to_path_buf()];
    let mut found: Option<(std::time::SystemTime, PathBuf)> = None;
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else if path.file_name().and_then(|n| n.to_str()).is_some_and(|n| {
                n.starts_with("rollout-") && n.ends_with(".jsonl") && n.contains(conversation)
            }) {
                let modified = entry
                    .metadata()
                    .and_then(|m| m.modified())
                    .unwrap_or(std::time::UNIX_EPOCH);
                if found.as_ref().is_none_or(|(t, _)| modified > *t) {
                    found = Some((modified, path));
                }
            }
        }
    }
    found.map(|(_, path)| path)
}

impl CodexTurn {
    /// The growth of a running total since an earlier reading of it.
    pub fn since(&self, earlier: &CodexTurn) -> CodexTurn {
        CodexTurn {
            input: self.input.saturating_sub(earlier.input),
            output: self.output.saturating_sub(earlier.output),
            reasoning: self.reasoning.saturating_sub(earlier.reasoning),
            cached: self.cached.saturating_sub(earlier.cached),
            window: self.window,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.input == 0 && self.output == 0
    }
}

/// The running totals of a Codex session file: the last one before `since` (Unix ms) and
/// the last one at or after it. `None` when the file has no count since then.
pub fn codex_totals(file: &Path, since: u64) -> Option<(CodexTurn, CodexTurn)> {
    let text = std::fs::read_to_string(file).ok()?;
    let mut before = CodexTurn::default();
    let mut last: Option<CodexTurn> = None;
    for line in text.lines().filter(|l| l.contains("\"token_count\"")) {
        let Ok(value) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        let info = &value["payload"]["info"];
        let total = &info["total_token_usage"];
        if !total.is_object() {
            continue;
        }
        let at = value["timestamp"]
            .as_str()
            .and_then(|t| DateTime::parse_from_rfc3339(t).ok())
            .map(|t| t.timestamp_millis() as u64)
            .unwrap_or(0);
        let n = |name: &str| total[name].as_u64().unwrap_or(0);
        let count = CodexTurn {
            input: n("input_tokens"),
            output: n("output_tokens"),
            reasoning: n("reasoning_output_tokens"),
            cached: n("cached_input_tokens"),
            window: info["model_context_window"].as_u64(),
        };
        if at < since {
            before = count;
        } else {
            last = Some(count);
        }
    }
    Some((before, last?))
}

/// The tokens of the turn that started at `since`: the running total at the end less the
/// total before the turn.
pub fn codex_turn(file: &Path, since: u64) -> Option<CodexTurn> {
    codex_totals(file, since).map(|(before, last)| last.since(&before))
}

fn window_name(minutes: Option<u64>, fallback: &str) -> String {
    match minutes {
        Some(m) if m % 1440 == 0 => format!("{}d", m / 1440),
        Some(m) if m % 60 == 0 => format!("{}h", m / 60),
        Some(m) => format!("{m}m"),
        None => fallback.into(),
    }
}

fn spending(records: &[&UsageRecord], now: u64) -> (UsageTotals, UsageTotals, UsageTotals) {
    let local =
        |at: u64| DateTime::from_timestamp_millis(at as i64).map(|t| t.with_timezone(&Local));
    let Some(today) = local(now) else {
        return Default::default();
    };
    let week = today.iso_week();
    let (mut day, mut seven, mut month) = (Vec::new(), Vec::new(), Vec::new());
    for record in records {
        let Some(at) = local(record.at) else { continue };
        if at.year() == today.year() && at.month() == today.month() {
            month.push(*record);
            if at.day() == today.day() {
                day.push(*record);
            }
        }
        if at.iso_week() == week {
            seven.push(*record);
        }
    }
    (
        usage::totals(day),
        usage::totals(seven),
        usage::totals(month),
    )
}

fn stored_samples(store: &Store, engine: &str, window: &str) -> Vec<Sample> {
    store
        .json_setting(&samples_key(engine, window))
        .ok()
        .flatten()
        .unwrap_or_default()
}

/// Where Codex keeps its sessions.
pub fn codex_home() -> Option<PathBuf> {
    std::env::var_os("CODEX_HOME")
        .map(PathBuf::from)
        .or_else(|| dirs::home_dir().map(|h| h.join(".codex")))
        .map(|home| home.join("sessions"))
}

/// When an agent's plan limit resets, as far as it said: Claude Code's last rate limit
/// update, or the fullest window in Codex's session files. `None` when nothing tells.
pub(crate) fn agent_reset(store: &Store, agent_id: &str, now: u64) -> Option<u64> {
    let engine = format!("agent:{agent_id}");
    if agent_id.contains("codex") {
        let (windows, _) = codex_home().filter(|p| p.is_dir()).and_then(|p| {
            let conversation = store
                .setting(&format!("codex_conversation:{agent_id}"))
                .ok()
                .flatten()?;
            codex_windows_for(&p, &conversation, now)
        })?;
        return windows
            .iter()
            .filter(|w| w.resets_at.is_some_and(|r| r > now))
            .max_by(|a, b| {
                a.used_percent
                    .unwrap_or(0.0)
                    .total_cmp(&b.used_percent.unwrap_or(0.0))
            })
            .and_then(|w| w.resets_at);
    }
    // The fullest window decides when the agent can work again.
    agent_windows(store, &engine)
        .iter()
        .filter_map(|w| stored_samples(store, &engine, w).last().copied())
        .filter(|s| s.resets_at.is_some_and(|r| r > now))
        .max_by(|a, b| a.value.total_cmp(&b.value))
        .and_then(|s| s.resets_at)
}

pub(crate) fn panel(
    shared: &Arc<Shared>,
    codex_sessions: Option<&Path>,
) -> Result<LimitsPanel, String> {
    let store = &shared.store;
    let now = shared.clock.now_ms();
    let claude_usage: Option<ClaudeUsage> = store.json_setting(CLAUDE_USAGE)?;
    let records = store.usage()?;
    let sessions = store.load_sessions()?;
    let mut engines: Vec<EngineLimits> = Vec::new();
    let entry = |engine: String, label: String| {
        let mine: Vec<&UsageRecord> = records.iter().filter(|r| r.engine == engine).collect();
        let (today, week, month) = spending(&mine, now);
        EngineLimits {
            engine,
            label,
            windows: Vec::new(),
            source: None,
            read_at: None,
            note: None,
            today,
            week,
            month,
        }
    };
    for provider in store.providers()? {
        let engine = format!("provider:{}", provider.id);
        let mut limits = entry(engine.clone(), provider.name.clone());
        let read: Option<ProviderLimits> =
            store.json_setting(&format!("limits:{}", provider.id))?;
        if let Some(read) = read {
            let mut window = |name: &str,
                              remaining: Option<u64>,
                              limit: Option<u64>,
                              unit: &str| {
                if let Some(remaining) = remaining {
                    limits.windows.push(LimitWindow {
                        name: name.into(),
                        used_percent: limit
                            .filter(|l| *l > 0)
                            .map(|l| 100.0 * (1.0 - remaining as f64 / l as f64)),
                        remaining: Some(remaining as f64),
                        limit: limit.map(|l| l as f64),
                        unit: unit.into(),
                        resets_at: None,
                        runs_out_at: forecast(&stored_samples(store, &engine, name), false, 0.0),
                    });
                }
            };
            window(
                "requests",
                read.requests_remaining,
                read.requests_limit,
                "requests",
            );
            window("tokens", read.tokens_remaining, read.tokens_limit, "tokens");
            if let Some(balance) = read.balance_usd {
                limits.windows.push(LimitWindow {
                    name: "balance".into(),
                    used_percent: None,
                    remaining: Some(balance),
                    limit: None,
                    unit: "usd".into(),
                    resets_at: None,
                    runs_out_at: forecast(&stored_samples(store, &engine, "balance"), false, 0.0),
                });
            }
            if let Some(diem) = read.balance_diem {
                limits.windows.push(LimitWindow {
                    name: "balance".into(),
                    used_percent: None,
                    remaining: Some(diem),
                    limit: None,
                    unit: "diem".into(),
                    resets_at: None,
                    runs_out_at: None,
                });
            }
            limits.source = Some("response headers".into());
            limits.read_at = Some(read.updated_at);
        }
        if limits.windows.is_empty() {
            limits.note = Some("The provider sends no limits or balance with its answers.".into());
        }
        engines.push(limits);
    }
    // Agents that ran a session here, once each.
    let mut agents: Vec<(String, String)> = Vec::new();
    for info in &sessions {
        if let (EngineKind::Agent, Some(id)) = (info.engine.kind, &info.engine.agent_id) {
            if !agents.iter().any(|(a, _)| a == id) {
                let name = info.engine.agent_name.clone().unwrap_or_else(|| id.clone());
                agents.push((id.clone(), name));
            }
        }
    }
    let codex_root = codex_sessions
        .map(Path::to_path_buf)
        .or_else(codex_home)
        .filter(|p| p.is_dir());
    if codex_root.is_some() && !agents.iter().any(|(id, _)| id.contains("codex")) {
        agents.push(("codex".into(), "Codex".into()));
    }
    for (id, name) in agents {
        let engine = format!("agent:{id}");
        let mut limits = entry(engine.clone(), name);
        if id.contains("codex") {
            let reading = codex_root.as_deref().and_then(|root| {
                let conversation = store
                    .setting(&format!("codex_conversation:{id}"))
                    .ok()
                    .flatten()?;
                codex_windows_for(root, &conversation, now)
            });
            if let Some((windows, read_at)) = reading {
                limits.windows = windows;
                limits.source = Some("~/.codex/sessions".into());
                limits.read_at = Some(read_at);
            }
        } else {
            for window in agent_windows(store, &engine) {
                let samples = stored_samples(store, &engine, &window);
                let Some(last) = samples.last() else { continue };
                if last.resets_at.is_some_and(|r| r <= now) {
                    continue;
                }
                limits.windows.push(LimitWindow {
                    name: window.clone(),
                    used_percent: Some(last.value),
                    remaining: None,
                    limit: None,
                    unit: "percent".into(),
                    resets_at: last.resets_at,
                    runs_out_at: forecast(&samples, true, 100.0),
                });
                limits.source = Some("ACP usage updates".into());
                limits.read_at = Some(limits.read_at.map_or(last.at, |r| r.max(last.at)));
            }
        }
        if is_claude(&id) && limits.windows.is_empty() {
            if let Some(reading) = claude_usage
                .as_ref()
                .filter(|r| now.saturating_sub(r.read_at) < 60_000)
            {
                limits.windows = reading
                    .windows
                    .iter()
                    .filter(|w| w.resets_at.is_none_or(|r| r > now))
                    .cloned()
                    .collect();
                if !limits.windows.is_empty() {
                    limits.source = Some("Claude subscription usage".into());
                    limits.read_at = Some(reading.read_at);
                }
            }
        }
        if limits.windows.is_empty() {
            limits.note = Some(
                "No current plan limits are available. Claude Code may report them through ACP or subscription usage; Codex writes them to its session files."
                    .into(),
            );
        }
        engines.push(limits);
    }
    let month: Vec<&UsageRecord> = records.iter().collect();
    let (_, _, month) = spending(&month, now);
    Ok(LimitsPanel {
        engines,
        cache_saved_month_usd: month.cache_saved_usd,
        routed_saved_month_usd: month.routed_saved_usd,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One minute.
    const M: u64 = 60_000;

    fn s(at: u64, value: f64) -> Sample {
        Sample {
            at,
            value,
            resets_at: Some(1_000 * M),
        }
    }

    #[test]
    fn the_forecast_needs_two_readings_and_a_pace() {
        assert_eq!(forecast(&[], true, 100.0), None);
        assert_eq!(forecast(&[s(0, 10.0)], true, 100.0), None);
        assert_eq!(forecast(&[s(0, 10.0), s(100 * M, 10.0)], true, 100.0), None);
        // 10 points per 10 minutes: from 30 at minute 20 to 100 takes 70 more.
        assert_eq!(
            forecast(&[s(0, 10.0), s(10 * M, 20.0), s(20 * M, 30.0)], true, 100.0),
            Some(90 * M)
        );
        // Out only after the reset: no forecast.
        assert_eq!(forecast(&[s(0, 0.0), s(900 * M, 1.0)], true, 100.0), None);
        // A new window does not mix with the old one.
        let mut fresh = s(300 * M, 5.0);
        fresh.resets_at = Some(2_000 * M);
        assert_eq!(
            forecast(&[s(0, 10.0), s(100 * M, 90.0), fresh], true, 100.0),
            None
        );
        // Amounts go down to zero.
        let left = |at, value| Sample {
            at,
            value,
            resets_at: None,
        };
        assert_eq!(
            forecast(&[left(0, 100.0), left(50 * M, 50.0)], false, 0.0),
            Some(100 * M)
        );
    }

    #[test]
    fn readings_seconds_apart_make_no_forecast() {
        // 3 to 4 percent within half a minute is no pace for the next hours.
        assert_eq!(forecast(&[s(0, 3.0), s(M / 2, 4.0)], true, 100.0), None);
        // The older reading far enough back is used instead.
        assert_eq!(
            forecast(&[s(0, 2.0), s(29 * M, 11.0), s(30 * M, 12.0)], true, 100.0),
            Some(30 * M + 88 * 3 * M)
        );
    }

    #[test]
    fn every_window_claude_code_reported_is_kept() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("henia.db")).unwrap();
        let update = |kind: &str, used: f64| {
            serde_json::json!({ "_meta": { "_claude/rateLimit": {
                "rateLimitType": kind, "utilization": used, "resetsAt": 4_000_000_000u64
            } } })
        };
        note_agent_meta(&store, "claude-code", &update("seven_day", 0.71), 1_000);
        note_agent_meta(&store, "claude-code", &update("five_hour", 0.2), 2_000);
        note_agent_meta(&store, "claude-code", &update("seven_day_opus", 0.4), 3_000);
        note_agent_meta(&store, "claude-code", &update("five_hour", 0.3), 4_000);
        assert_eq!(
            agent_windows(&store, "agent:claude-code"),
            vec!["7d".to_string(), "5h".into(), "7d:Opus".into()]
        );
        let five = stored_samples(&store, "agent:claude-code", "5h");
        assert!(five.last().is_some_and(|s| (s.value - 30.0).abs() < 1e-9));
        // The fullest window decides when the agent can work again.
        assert_eq!(
            agent_reset(&store, "claude-code", 5_000),
            Some(4_000_000_000_000)
        );
    }

    #[test]
    fn claude_windows_keep_their_kind() {
        assert_eq!(claude_window("five_hour"), "5h");
        assert_eq!(claude_window("seven_day"), "7d");
        assert_eq!(claude_window("seven_day_opus"), "7d:Opus");
        assert_eq!(claude_window("seven_day_sonnet"), "7d:Sonnet");
        assert_eq!(claude_window("overage"), "overage");
    }

    #[test]
    fn subscription_usage_is_percent_and_unknown_is_not_zero() {
        let value = serde_json::json!({
            "five_hour": {"utilization": 0.5, "resets_at": "2100-01-01T00:00:00Z"},
            "seven_day": {"utilization": 1.0, "resets_at": null},
            "seven_day_sonnet": {"utilization": 0, "resets_at": "2100-01-01T00:00:00Z"},
            "seven_day_opus": {"utilization": null},
            "seven_day_expired": {"utilization": 99, "resets_at": "1970-01-01T00:00:01Z"},
            "seven_day_invalid": {"utilization": 101},
            "seven_day_bad_reset": {"utilization": 10, "resets_at": "invalid"},
            "extra_usage": {"utilization": 20}
        });
        let windows = claude_usage(&value, 1_000);
        assert_eq!(windows.len(), 3);
        assert_eq!(
            windows
                .iter()
                .find(|w| w.name == "5h")
                .unwrap()
                .used_percent,
            Some(0.5)
        );
        assert_eq!(
            windows.iter().find(|w| w.name == "5h").unwrap().resets_at,
            Some(4_102_444_800_000)
        );
        assert_eq!(
            windows
                .iter()
                .find(|w| w.name == "7d")
                .unwrap()
                .used_percent,
            Some(1.0)
        );
        assert_eq!(
            windows
                .iter()
                .find(|w| w.name == "7d:Sonnet")
                .unwrap()
                .used_percent,
            Some(0.0)
        );
        assert!(claude_usage(&serde_json::json!({"five_hour": {"resets_at": null}}), 0).is_empty());
    }

    #[test]
    fn subscription_credentials_are_read_only_and_expired_tokens_are_not_used() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join(".credentials.json");
        let bytes = br#"{"claudeAiOauth":{"accessToken":"fixture-token","refreshToken":"fixture-refresh","expiresAt":2000}}"#;
        std::fs::write(&file, bytes).unwrap();
        assert!(claude_token(dir.path(), 1_999).is_some());
        assert!(claude_token(dir.path(), 2_000).is_none());
        assert_eq!(std::fs::read(&file).unwrap(), bytes);
        assert!(claude_token(&dir.path().join("missing"), 0).is_none());
    }

    #[tokio::test]
    async fn subscription_http_failures_do_not_become_limits() {
        use axum::{routing::get, Json, Router};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let routes = Router::new()
            .route(
                "/usage",
                get(|headers: axum::http::HeaderMap| async move {
                    assert!(headers
                        .get("authorization")
                        .is_some_and(|v| v == "Bearer fixture-token"));
                    assert!(headers
                        .get("anthropic-beta")
                        .is_some_and(|v| v == "oauth-2025-04-20"));
                    Json(serde_json::json!({"five_hour": {"utilization": 0.5, "resets_at": null}}))
                }),
            )
            .route(
                "/unauthorized",
                get(|| async { axum::http::StatusCode::UNAUTHORIZED }),
            )
            .route(
                "/limited",
                get(|| async { axum::http::StatusCode::TOO_MANY_REQUESTS }),
            )
            .route("/invalid", get(|| async { "not json" }))
            .route(
                "/empty",
                get(|| async { Json(serde_json::json!({"five_hour": null})) }),
            );
        let server = tokio::spawn(async move { axum::serve(listener, routes).await.unwrap() });
        let reading = fetch_claude_usage(&format!("{url}/usage"), "fixture-token", 100)
            .await
            .unwrap();
        assert_eq!(reading.windows[0].used_percent, Some(0.5));
        for path in ["unauthorized", "limited", "invalid", "empty"] {
            assert!(
                fetch_claude_usage(&format!("{url}/{path}"), "fixture-token", 100)
                    .await
                    .is_none()
            );
        }
        server.abort();
        let _ = server.await;
    }

    #[tokio::test]
    async fn office_core_panel_uses_its_claude_usage_and_keeps_codex_and_acp() {
        use henia_protocol::{Command, EngineInfo, ResponseData, SessionInfo};
        let data = tempfile::tempdir().unwrap();
        let app = crate::App::open(&crate::data::DataDir {
            path: data.path().into(),
            portable: true,
        })
        .unwrap();
        let shared = app.shared();
        let now = shared.clock.now_ms();
        for id in ["claude-acp", "codex", "other-agent"] {
            let mut info: SessionInfo = serde_json::from_value(serde_json::json!({
                "id": id, "title": id, "project_path": data.path(), "state": "idle",
                "permission_mode": "ask", "context_tokens": 0, "created_at": now, "updated_at": now
            }))
            .unwrap();
            info.engine = EngineInfo {
                kind: EngineKind::Agent,
                agent_id: Some(id.into()),
                ..Default::default()
            };
            shared.store.save_session(&info, &[]).unwrap();
        }
        // A normal answer may carry context usage and rate-limit status without utilization.
        note_agent_meta(
            &shared.store,
            "claude-acp",
            &serde_json::json!({
                "used": 1000, "size": 200000, "_meta": {"_claude/rateLimit": {"status": "allowed"}}
            }),
            now,
        );
        let root = data.path().join("codex-sessions");
        std::fs::create_dir(&root).unwrap();
        std::fs::write(root.join("rollout-connected.jsonl"), serde_json::json!({
            "timestamp": "2026-11-18T10:00:00Z", "payload": {"rate_limits": {
                "primary": {"used_percent": 17, "window_minutes": 300, "resets_at": 4102444800_u64}
            }}
        }).to_string()).unwrap();
        shared
            .store
            .set_setting("codex_conversation:codex", Some("connected"))
            .unwrap();
        assert!(panel(&shared, Some(&root))
            .unwrap()
            .engines
            .iter()
            .find(|e| e.engine == "agent:claude-acp")
            .unwrap()
            .windows
            .is_empty());
        let mut usage = ClaudeUsage {
            windows: claude_usage(
                &serde_json::json!({"five_hour": {"utilization": 1, "resets_at": "2100-01-01T00:00:00Z"}}),
                now,
            ),
            read_at: now,
        };
        shared.store.set_json_setting(CLAUDE_USAGE, &usage).unwrap();
        shared
            .store
            .set_json_setting("claude_usage_checked_at", &now)
            .unwrap();
        // This is the same command served by a remote Office core. No real credentials/network.
        let ResponseData::LimitsPanel {
            panel: command_panel,
        } = app.handle(Command::GetLimitsPanel).await.unwrap()
        else {
            panic!()
        };
        let claude = command_panel
            .engines
            .iter()
            .find(|e| e.engine == "agent:claude-acp")
            .unwrap();
        assert_eq!(claude.windows[0].used_percent, Some(1.0));
        assert_eq!(claude.source.as_deref(), Some("Claude subscription usage"));
        assert_eq!(claude.read_at, Some(now));
        for (read_at, reset) in [(now - 60_000, 4_102_444_800_000), (now, now)] {
            usage.read_at = read_at;
            usage.windows[0].resets_at = Some(reset);
            shared.store.set_json_setting(CLAUDE_USAGE, &usage).unwrap();
            let snapshot = panel(&shared, Some(&root)).unwrap();
            let claude = snapshot
                .engines
                .iter()
                .find(|e| e.engine == "agent:claude-acp")
                .unwrap();
            assert!(claude.windows.is_empty());
            assert!(claude.source.is_none());
            assert!(claude.read_at.is_none());
            assert!(claude.note.is_some());
        }
        usage.read_at = now;
        usage.windows[0].resets_at = Some(4_102_444_800_000);
        shared.store.set_json_setting(CLAUDE_USAGE, &usage).unwrap();
        let panel = panel(&shared, Some(&root)).unwrap();
        assert_eq!(
            panel
                .engines
                .iter()
                .find(|e| e.engine == "agent:codex")
                .unwrap()
                .windows[0]
                .used_percent,
            Some(17.0)
        );
        assert!(panel
            .engines
            .iter()
            .find(|e| e.engine == "agent:other-agent")
            .unwrap()
            .windows
            .is_empty());
        note_agent_meta(
            &shared.store,
            "claude-acp",
            &serde_json::json!({"_meta": {"_claude/rateLimit": {
                "utilization": 0.2, "rateLimitType": "five_hour", "resetsAt": 4102444800_u64
            }}}),
            now,
        );
        let panel = super::panel(&shared, Some(&root)).unwrap();
        let claude = panel
            .engines
            .iter()
            .find(|e| e.engine == "agent:claude-acp")
            .unwrap();
        assert_eq!(claude.windows[0].used_percent, Some(20.0));
        assert_eq!(claude.source.as_deref(), Some("ACP usage updates"));
    }

    #[test]
    fn a_codex_turn_is_the_growth_of_its_running_total() {
        let dir = tempfile::tempdir().unwrap();
        let day = dir.path().join("2026/11/15");
        std::fs::create_dir_all(&day).unwrap();
        let line = |time: &str, input: u64, output: u64| {
            format!(
                r#"{{"timestamp":"{time}","type":"event_msg","payload":{{"type":"token_count","info":{{"total_token_usage":{{"input_tokens":{input},"cached_input_tokens":10,"output_tokens":{output},"reasoning_output_tokens":0}},"model_context_window":475000}}}}}}"#
            )
        };
        let text = [
            line("2026-11-15T10:00:00Z", 1000, 50),
            line("2026-11-15T10:05:00Z", 3000, 80),
            line("2026-11-15T10:05:01Z", 3000, 80),
        ]
        .join(
            "
",
        );
        let file = day.join("rollout-2026-11-15T10-00-00-abc-123.jsonl");
        std::fs::write(&file, text).unwrap();
        assert_eq!(codex_rollout(dir.path(), "abc-123"), Some(file.clone()));
        assert_eq!(codex_rollout(dir.path(), "other"), None);
        let since = DateTime::parse_from_rfc3339("2026-11-15T10:04:00Z")
            .unwrap()
            .timestamp_millis() as u64;
        let turn = codex_turn(&file, since).unwrap();
        assert_eq!(
            (turn.input, turn.output, turn.window),
            (2000, 30, Some(475000))
        );
        // No count after the start: unknown, not zero.
        assert_eq!(codex_turn(&file, since + 3_600_000), None);
    }

    #[test]
    fn codex_windows_come_from_its_session_files() {
        let dir = tempfile::tempdir().unwrap();
        let day = dir.path().join("2026/11/15");
        std::fs::create_dir_all(&day).unwrap();
        let line = |time: &str, primary: f64| {
            format!(
                r#"{{"timestamp":"{time}","type":"event_msg","payload":{{"type":"token_count","info":null,"rate_limits":{{"limit_id":"codex","primary":{{"used_percent":{primary},"window_minutes":300,"resets_at":4102444800}},"secondary":{{"used_percent":13.0,"window_minutes":10080,"resets_at":4102444800}}}}}}}}"#
            )
        };
        let text = [
            r#"{"timestamp":"2026-11-15T10:00:00Z","type":"session_meta","payload":{}}"#
                .to_string(),
            line("2026-11-15T10:00:00Z", 10.0),
            line("2026-11-15T11:00:00Z", 30.0),
        ]
        .join("\n");
        std::fs::write(day.join("rollout-a.jsonl"), text).unwrap();
        let (windows, read_at) = codex_windows(dir.path()).unwrap();
        assert_eq!(windows.len(), 2);
        assert_eq!(windows[0].name, "5h");
        assert_eq!(windows[1].name, "7d");
        assert_eq!(windows[0].used_percent, Some(30.0));
        assert_eq!(windows[0].resets_at, Some(4_102_444_800_000));
        // 20 points an hour: 70 more take three and a half hours.
        let eleven = DateTime::parse_from_rfc3339("2026-11-15T11:00:00Z")
            .unwrap()
            .timestamp_millis() as u64;
        assert_eq!(read_at, eleven);
        assert_eq!(
            windows[0].runs_out_at,
            Some(eleven + 3 * 3_600_000 + 1_800_000)
        );
        assert_eq!(windows[1].runs_out_at, None, "one reading only");
    }
    #[test]
    fn a_newer_review_session_does_not_replace_the_connected_conversations_limits() {
        let dir = tempfile::tempdir().unwrap();
        let event = |used| {
            serde_json::json!({ "timestamp":"2026-11-16T12:00:00Z", "payload": {"rate_limits": { "primary": {"used_percent":used,"window_minutes":300,"resets_at":4102444800_u64} }}}).to_string()
        };
        std::fs::write(dir.path().join("rollout-active-123.jsonl"), event(17)).unwrap();
        std::fs::write(dir.path().join("rollout-review-456.jsonl"), event(95)).unwrap();
        assert_eq!(
            codex_windows_for(dir.path(), "active-123", crate::now_ms())
                .unwrap()
                .0[0]
                .used_percent,
            Some(17.0)
        );
        assert!(codex_windows_for(dir.path(), "missing", crate::now_ms()).is_none());
    }

    #[test]
    fn expired_codex_windows_are_not_current_subscription_readings() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("rollout-expired.jsonl");
        let event = serde_json::json!({
            "timestamp": "2026-11-16T12:00:00Z",
            "payload": { "rate_limits": {
                "primary": { "used_percent": 100, "window_minutes": 300, "resets_at": 1 },
                "secondary": { "used_percent": 20, "window_minutes": 10080, "resets_at": 4102444800_u64 }
            }}
        });
        std::fs::write(&file, event.to_string()).unwrap();
        assert_eq!(codex_windows_file(&file, 999).unwrap().0.len(), 2);
        let (windows, _) = codex_windows_file(&file, 1000).unwrap();
        assert_eq!(windows.len(), 1);
        assert_eq!(windows[0].name, "7d");
        assert_eq!(windows[0].used_percent, Some(20.0));
        assert!(codex_windows_file(&file, 4_102_444_800_000).is_none());
    }
}
