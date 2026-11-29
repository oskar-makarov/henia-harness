//! Spending: the cost of one request, and reports grouped by session, engine, model, day
//! and month. An unknown cost stays unknown: it is counted apart, never as zero.

use std::collections::{BTreeMap, HashMap};

use chrono::{DateTime, Local};
use henia_protocol::{
    CostSource, ModelInfo, SessionInfo, UsageGroup, UsageRecord, UsageReport, UsageTotals,
};

/// The cost of a request: what the provider said, else the model's prices, else unknown.
pub fn cost(
    reported: Option<f64>,
    model: Option<&ModelInfo>,
    input: u32,
    output: u32,
) -> (Option<f64>, CostSource) {
    if let Some(usd) = reported {
        return (Some(usd), CostSource::Provider);
    }
    match model.and_then(|m| Some((m.input_usd?, m.output_usd?))) {
        Some((input_usd, output_usd)) => (
            Some((f64::from(input) * input_usd + f64::from(output) * output_usd) / 1_000_000.0),
            CostSource::Prices,
        ),
        None => (None, CostSource::Unknown),
    }
}

/// The cost of a request with the prompt cache counted. `input` includes the `cached` and
/// `written` tokens, as OpenAI-style usage reports them. Returns the cost, its source and
/// what the cache saved against the plain input price (writes cost extra, so it may be
/// below zero). A cost the provider reported already has the discount in it.
pub fn cost_with_cache(
    reported: Option<f64>,
    model: Option<&ModelInfo>,
    input: u32,
    cached: u32,
    written: u32,
    output: u32,
) -> (Option<f64>, CostSource, Option<f64>) {
    let cached = cached.min(input);
    let written = written.min(input - cached);
    let prices = model.and_then(|m| Some((m.input_usd?, m.output_usd?)));
    let read_price = |input_usd: f64| model.and_then(|m| m.cache_read_usd).unwrap_or(input_usd);
    let write_price = |input_usd: f64| model.and_then(|m| m.cache_write_usd).unwrap_or(input_usd);
    let saved = prices.and_then(|(input_usd, _)| {
        (cached > 0 || written > 0).then(|| {
            (f64::from(cached) * (input_usd - read_price(input_usd))
                - f64::from(written) * (write_price(input_usd) - input_usd))
                / 1_000_000.0
        })
    });
    if let Some(usd) = reported {
        return (Some(usd), CostSource::Provider, saved);
    }
    match prices {
        Some((input_usd, output_usd)) => {
            let plain = f64::from(input - cached - written);
            let usd = (plain * input_usd
                + f64::from(cached) * read_price(input_usd)
                + f64::from(written) * write_price(input_usd)
                + f64::from(output) * output_usd)
                / 1_000_000.0;
            (Some(usd), CostSource::Prices, saved)
        }
        None => (None, CostSource::Unknown, None),
    }
}

pub fn add(totals: &mut UsageTotals, record: &UsageRecord) {
    totals.cache_write_tokens += u64::from(record.cache_write_tokens);
    totals.cache_saved_usd += record.cache_saved_usd.unwrap_or(0.0);
    totals.routed_saved_usd += record.routed_saved_usd.unwrap_or(0.0);
    totals.requests += 1;
    totals.input_tokens += u64::from(record.input_tokens);
    totals.output_tokens += u64::from(record.output_tokens);
    totals.reasoning_tokens += u64::from(record.reasoning_tokens);
    totals.cached_tokens += u64::from(record.cached_tokens);
    match record.cost_usd {
        Some(usd) => totals.cost_usd += usd,
        None => totals.unknown_cost_requests += 1,
    }
}

pub fn totals<'a>(records: impl IntoIterator<Item = &'a UsageRecord>) -> UsageTotals {
    let mut totals = UsageTotals::default();
    for record in records {
        add(&mut totals, record);
    }
    totals
}

/// The session and everything it started, directly or through its children.
pub fn subtree(sessions: &[SessionInfo], root: &str) -> Vec<String> {
    let mut ids = vec![root.to_string()];
    let mut next = 0;
    while next < ids.len() {
        let parent = ids[next].clone();
        for child in sessions
            .iter()
            .filter(|s| s.parent_id.as_deref() == Some(&parent))
        {
            // A broken parent chain may loop back.
            if !ids.contains(&child.id) {
                ids.push(child.id.clone());
            }
        }
        next += 1;
    }
    ids
}

/// The top of the session's family.
pub fn root(sessions: &[SessionInfo], id: &str) -> String {
    let mut current = id.to_string();
    // The depth bound guards against a broken parent chain.
    for _ in 0..64 {
        match sessions
            .iter()
            .find(|s| s.id == current)
            .and_then(|s| s.parent_id.clone())
        {
            Some(parent) => current = parent,
            None => break,
        }
    }
    current
}

/// `names` gives readable labels for engines (`provider:<id>`, `agent:<id>`).
pub fn report(
    records: &[UsageRecord],
    sessions: &[SessionInfo],
    scope: Option<&str>,
    names: &HashMap<String, String>,
) -> UsageReport {
    let in_scope: Vec<&UsageRecord> = match scope {
        Some(id) => {
            let ids = subtree(sessions, id);
            records
                .iter()
                .filter(|r| ids.contains(&r.session_id))
                .collect()
        }
        None => records.iter().collect(),
    };
    let group = |key: &dyn Fn(&UsageRecord) -> String, label: &dyn Fn(&str) -> Option<String>| {
        let mut groups: BTreeMap<String, UsageTotals> = BTreeMap::new();
        for record in &in_scope {
            add(groups.entry(key(record)).or_default(), record);
        }
        groups
            .into_iter()
            .map(|(key, totals)| UsageGroup {
                label: label(&key),
                key,
                totals,
            })
            .collect::<Vec<_>>()
    };
    let local = |at: u64, format: &str| {
        DateTime::from_timestamp_millis(at as i64)
            .map(|t| t.with_timezone(&Local).format(format).to_string())
            .unwrap_or_default()
    };
    let title = |id: &str| {
        sessions
            .iter()
            .find(|s| s.id == id)
            .map(|s| s.title.clone())
    };
    let mut by_day = group(&|r| local(r.at, "%Y-%m-%d"), &|_| None);
    let mut by_month = group(&|r| local(r.at, "%Y-%m"), &|_| None);
    by_day.reverse();
    by_month.reverse();
    UsageReport {
        total: totals(in_scope.iter().copied()),
        by_session: group(&|r| r.session_id.clone(), &title),
        by_engine: group(&|r| r.engine.clone(), &|key| names.get(key).cloned()),
        by_model: group(&|r| r.model.clone().unwrap_or_default(), &|_| None),
        by_day,
        by_month,
        by_schedule: {
            let mut groups = group(&|r| r.schedule_id.clone().unwrap_or_default(), &|_| None);
            groups.retain(|g| !g.key.is_empty());
            groups
        },
        by_purpose: group(
            &|r| r.purpose.clone().unwrap_or_else(|| "chat".into()),
            &|_| None,
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(session: &str, engine: &str, cost_usd: Option<f64>, at: u64) -> UsageRecord {
        UsageRecord {
            at,
            session_id: session.into(),
            engine: engine.into(),
            model: Some("m".into()),
            input_tokens: 100,
            output_tokens: 10,
            reasoning_tokens: 0,
            cached_tokens: 0,
            cost_usd,
            cost_source: if cost_usd.is_some() {
                CostSource::Provider
            } else {
                CostSource::Unknown
            },
            schedule_id: None,
            purpose: None,
            ..Default::default()
        }
    }

    #[test]
    fn cache_discount_is_counted() {
        let model = ModelInfo {
            input_usd: Some(3.0),
            output_usd: Some(15.0),
            cache_read_usd: Some(0.3),
            cache_write_usd: Some(3.75),
            ..Default::default()
        };
        // 10 000 prompt tokens: 8 000 from the cache, 1 000 written, 1 000 plain.
        let (usd, source, saved) = cost_with_cache(None, Some(&model), 10_000, 8_000, 1_000, 100);
        assert_eq!(source, CostSource::Prices);
        let expected = (1_000.0 * 3.0 + 8_000.0 * 0.3 + 1_000.0 * 3.75 + 100.0 * 15.0) / 1e6;
        assert!((usd.unwrap() - expected).abs() < 1e-12);
        let expected_saved = (8_000.0 * 2.7 - 1_000.0 * 0.75) / 1e6;
        assert!((saved.unwrap() - expected_saved).abs() < 1e-12);
        // A reported cost is kept as it is; the saving still comes from the prices.
        let (usd, source, saved) = cost_with_cache(Some(0.01), Some(&model), 10_000, 8_000, 0, 1);
        assert_eq!((usd, source), (Some(0.01), CostSource::Provider));
        assert!(saved.unwrap() > 0.0);
        // Without cache prices, cached tokens cost the input price: nothing saved.
        let plain = ModelInfo {
            input_usd: Some(1.0),
            output_usd: Some(1.0),
            ..Default::default()
        };
        assert_eq!(
            cost_with_cache(None, Some(&plain), 100, 50, 0, 0).2,
            Some(0.0)
        );
        assert_eq!(cost_with_cache(None, None, 100, 50, 0, 0).2, None);
        let mut totals = UsageTotals::default();
        add(
            &mut totals,
            &UsageRecord {
                cache_saved_usd: Some(0.5),
                ..Default::default()
            },
        );
        assert!((totals.cache_saved_usd - 0.5).abs() < 1e-12);
    }

    #[test]
    fn cost_prefers_the_report_then_prices() {
        let priced = ModelInfo {
            input_usd: Some(2.0),
            output_usd: Some(10.0),
            ..Default::default()
        };
        assert_eq!(
            cost(Some(0.5), Some(&priced), 1, 1),
            (Some(0.5), CostSource::Provider)
        );
        let (usd, source) = cost(None, Some(&priced), 1_000, 100);
        assert_eq!(source, CostSource::Prices);
        assert!((usd.unwrap() - 0.003).abs() < 1e-12);
        assert_eq!(
            cost(None, Some(&ModelInfo::default()), 1, 1),
            (None, CostSource::Unknown)
        );
        assert_eq!(cost(None, None, 1, 1), (None, CostSource::Unknown));
    }

    #[test]
    fn a_broken_parent_chain_ends() {
        let session = |id: &str, parent: &str| -> SessionInfo {
            serde_json::from_value(serde_json::json!({
                "id": id, "parent_id": parent, "title": id, "project_path": "", "state": "idle",
                "permission_mode": "ask", "context_tokens": 0, "created_at": 0, "updated_at": 0
            }))
            .unwrap()
        };
        // a -> b -> a, and c is its own parent.
        let sessions = vec![session("a", "b"), session("b", "a"), session("c", "c")];
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send((subtree(&sessions, "a"), subtree(&sessions, "c")));
        });
        let (family, own) = rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("the walk did not end");
        assert_eq!(family, ["a", "b"]);
        assert_eq!(own, ["c"]);
    }

    #[test]
    fn unknown_costs_are_not_zero_and_children_count_in_their_root() {
        let session = |id: &str, parent: Option<&str>| {
            SessionInfo {
            id: id.into(),
            title: id.into(),
            parent_id: parent.map(str::to_string),
            ..serde_json::from_value(serde_json::json!({
                "id": id, "title": id, "project_path": "", "state": "idle", "permission_mode": "ask",
                "provider_id": null, "model": null, "model_info": null, "context_tokens": 0,
                "last_error": null, "created_at": 0, "updated_at": 0
            }))
            .unwrap()
        }
        };
        let sessions = vec![
            session("a", None),
            session("b", Some("a")),
            session("c", Some("b")),
            session("x", None),
        ];
        assert_eq!(subtree(&sessions, "a"), ["a", "b", "c"]);
        assert_eq!(root(&sessions, "c"), "a");

        let records = vec![
            record("a", "provider:p", Some(0.25), 0),
            record("b", "agent:mock", None, 0),
            record("c", "provider:p", Some(0.5), 0),
            record("x", "provider:p", Some(1.0), 0),
        ];
        let names = HashMap::from([("provider:p".to_string(), "Venice".to_string())]);
        let report = report(&records, &sessions, Some("a"), &names);
        assert_eq!(report.total.requests, 3);
        assert!((report.total.cost_usd - 0.75).abs() < 1e-12);
        assert_eq!(report.total.unknown_cost_requests, 1);
        assert_eq!(report.by_session.len(), 3);
        let engine = report
            .by_engine
            .iter()
            .find(|g| g.key == "provider:p")
            .unwrap();
        assert_eq!(engine.label.as_deref(), Some("Venice"));
        assert_eq!(engine.totals.requests, 2);
        assert_eq!(report.by_day.len(), 1);

        let everything = super::report(&records, &sessions, None, &names);
        assert_eq!(everything.total.requests, 4);
    }
}
