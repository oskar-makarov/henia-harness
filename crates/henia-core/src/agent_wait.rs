//! `wait_for` in a session: the turn sleeps while the conditions are checked, the feed
//! shows one live line, and a wait in the background tells the agent with a message.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use henia_protocol::{Delivery, Event, ToolCall, ToolResult, WaitCondition, WaitInfo, WaitState};
use serde::Deserialize;
use tokio_util::sync::CancellationToken;

use super::{parse_arguments, Session, STOPPED};
use crate::{new_id, now_ms, wait};

pub(super) const NAME: &str = wait::NAME;

#[derive(Deserialize)]
struct Args {
    conditions: Vec<WaitCondition>,
    #[serde(default)]
    all: bool,
    timeout_seconds: Option<u64>,
    #[serde(default)]
    background: bool,
}

fn local(url: &str) -> bool {
    reqwest::Url::parse(url)
        .ok()
        .and_then(|u| u.host_str().map(str::to_string))
        .is_some_and(|h| loopback(&h))
}

/// Only addresses that stay on this computer.
fn loopback(host: &str) -> bool {
    let host = host.trim().trim_start_matches('[').trim_end_matches(']');
    host.is_empty()
        || host.eq_ignore_ascii_case("localhost")
        || host
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback())
}

impl Session {
    pub(super) async fn run_wait(
        self: &Arc<Self>,
        call: &ToolCall,
        cancel: &CancellationToken,
    ) -> (ToolResult, bool) {
        let failed = |text: String| (ToolResult::Text { text }, true);
        let args: Args = match parse_arguments(&call.arguments)
            .map_err(|e| e.to_string())
            .and_then(|v| serde_json::from_value(v).map_err(|e| e.to_string()))
        {
            Ok(args) => args,
            Err(error) => return failed(format!("Invalid arguments: {error}")),
        };
        if args.conditions.is_empty() {
            return failed("Give at least one condition.".into());
        }
        let root = PathBuf::from(self.info().project_path);
        let roots = self.roots();
        for condition in &args.conditions {
            let path = match condition {
                WaitCondition::Output {
                    path: Some(path), ..
                } => Some(path),
                WaitCondition::File { path, .. } => Some(path),
                _ => None,
            };
            if let Some(path) = path {
                if !crate::tools::resolve_within(&root, &roots, path).1 {
                    return failed(format!(
                        "{path} is outside the project folders. Wait for files inside them."
                    ));
                }
            }
            // An address on another computer learns that the agent is waiting: asked like
            // web_fetch. Local servers are what waits are usually for.
            let remote = match condition {
                WaitCondition::Http { url, .. } if !local(url) => Some(url.clone()),
                WaitCondition::Port { host, port, .. } if !loopback(host) => {
                    Some(format!("{host}:{port}"))
                }
                _ => None,
            };
            if let Some(target) = remote {
                if let Err(refusal) = self.allow_web(call, &target, "Check a web address").await {
                    return failed(refusal);
                }
            }
        }
        let timeout_secs = args
            .timeout_seconds
            .unwrap_or(wait::DEFAULT_TIMEOUT_SECS)
            .clamp(1, wait::MAX_TIMEOUT_SECS);
        let mut info = WaitInfo {
            id: new_id(),
            call_id: call.id.clone(),
            conditions: args.conditions,
            all: args.all,
            background: args.background,
            state: WaitState::Waiting,
            started_at: now_ms(),
            timeout_ms: timeout_secs * 1000,
            ended_at: None,
            outcome: None,
        };
        let token = wait::register(&info.id);
        self.emit(Event::WaitUpdated { wait: info.clone() });
        let timeout = Duration::from_secs(timeout_secs);

        if info.background {
            let session = self.clone();
            let id = info.id.clone();
            tokio::spawn(async move {
                let outcome = wait::wait_in(
                    &info.conditions,
                    info.all,
                    timeout,
                    &token,
                    &root,
                    &session.id,
                )
                .await;
                wait::unregister(&info.id);
                info.state = outcome.state;
                info.ended_at = Some(now_ms());
                info.outcome = Some(outcome.summary.clone());
                session.emit(Event::WaitUpdated { wait: info.clone() });
                let text = format!(
                    "[Background wait {} ended] {}",
                    info.id,
                    wait::result_text(&outcome)
                );
                let text = session.shared.vault.scrubber().scrub(&text).into_owned();
                let _ = session.send_message(text, Delivery::Queue);
            });
            return (
                ToolResult::Text {
                    text: format!(
                        "Waiting in the background (wait {id}). A message will tell you how it \
                         ended; go on with other work meanwhile."
                    ),
                },
                false,
            );
        }

        let outcome = tokio::select! {
            outcome = wait::wait_in(&info.conditions, info.all, timeout, &token, &root, &self.id) => outcome,
            _ = cancel.cancelled() => wait::Outcome {
                state: WaitState::Cancelled,
                summary: STOPPED.trim_end_matches('.').to_lowercase(),
                detail: None,
            },
        };
        wait::unregister(&info.id);
        info.state = outcome.state;
        info.ended_at = Some(now_ms());
        info.outcome = Some(outcome.summary.clone());
        self.emit(Event::WaitUpdated { wait: info });
        let is_error = matches!(outcome.state, WaitState::Failed);
        (
            ToolResult::Text {
                text: wait::result_text(&outcome),
            },
            is_error,
        )
    }
}
