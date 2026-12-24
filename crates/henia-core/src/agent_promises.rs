//! The session's side of the project's memory of what was promised (`project_promises`)
//! and of where changes are (`where_is_my_change`).

use std::path::PathBuf;
use std::sync::Arc;

use henia_protocol::{HookEvent, ToolCall, ToolResult};
use henia_provider::ToolDef;
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use super::{Session, STOPPED};
use crate::{hooks, lock, promises, targets, web};

pub(super) const NAMES: [&str; 2] = [promises::NAME, targets::NAME];

pub(super) fn defs() -> Vec<ToolDef> {
    vec![promises::tool_def(), targets::tool_def()]
}

impl Session {
    /// The promises as the system message had them first: adding one in the middle of a
    /// session must not change the prefix the provider has cached. The agent sees its own
    /// addition in the tool result.
    pub(super) fn promises_block(&self, project: &str) -> Option<henia_protocol::PromptBlock> {
        if let Some(kept) = lock(&self.data).frozen_promises.clone() {
            return kept;
        }
        let block = promises::block(&self.shared.store, project, promises::NAME);
        lock(&self.data).frozen_promises = Some(block.clone());
        block
    }

    pub(super) async fn run_promises(
        self: &Arc<Self>,
        call: &ToolCall,
        cancel: &CancellationToken,
    ) -> (ToolResult, bool) {
        let result = tokio::select! {
            result = self.promises_action(call, cancel) => result,
            _ = cancel.cancelled() => Err(STOPPED.into()),
        };
        match result {
            Ok(text) => (ToolResult::Text { text }, false),
            Err(text) => (ToolResult::Text { text }, true),
        }
    }

    async fn promises_action(
        self: &Arc<Self>,
        call: &ToolCall,
        cancel: &CancellationToken,
    ) -> Result<String, String> {
        // What is kept must not hold secret values the model may have seen.
        let arguments = self
            .shared
            .vault
            .scrubber()
            .scrub(&call.arguments)
            .into_owned();
        let args: Value = serde_json::from_str(if arguments.trim().is_empty() {
            "{}"
        } else {
            &arguments
        })
        .map_err(|e| format!("The arguments are not valid JSON ({e})."))?;
        let project = self.info().project_path;
        if call.name == promises::NAME {
            // Later sessions read a promise as the owner's requirement, so the owner says
            // yes first, whatever the access mode: the words may come from a file or a page.
            if args["action"] == "add" {
                let mut shown = args["text"].as_str().unwrap_or_default().trim().to_string();
                if let Some(check) = args["check"].as_str().map(str::trim) {
                    if !check.is_empty() {
                        shown.push_str(&format!("\n{check}"));
                    }
                }
                let allowed = !shown.is_empty()
                    && self
                        .ask_once(
                            henia_protocol::PermissionKind::Promise,
                            promises::NAME,
                            call.id.clone(),
                            &shown,
                            cancel,
                        )
                        .await?;
                if !allowed && !shown.is_empty() {
                    return Err("The user did not allow saving this promise.".into());
                }
            }
            return promises::run(&self.shared.store, &project, &args);
        }
        if let Some(done) = targets::edit(&self.shared.store, &project, &args) {
            return done;
        }
        let all = targets::list(&self.shared.store, &project)?;
        if all.is_empty() {
            return Ok("This project has no targets yet. Add each place the project is deployed to with action set (name and command, url or builtin).".into());
        }
        let only = args["name"].as_str();
        let wanted: Vec<String> = args["commits"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .take(30)
            .map(str::to_string)
            .collect();
        let mut out = Vec::new();
        for target in all.iter().filter(|t| only.is_none_or(|n| n == t.name)) {
            let (source, answer) = match self.ask_target(call, target, cancel).await {
                Ok(Some(found)) => found,
                other => {
                    let why = other.err();
                    match targets::marked(target) {
                        Some(answer) => {
                            let mut source = "the mark made after a deployment".to_string();
                            if let Some(at) = target
                                .marked_at
                                .and_then(chrono::DateTime::from_timestamp_millis)
                            {
                                source.push_str(&format!(" on {}", at.format("%Y-%m-%d")));
                            }
                            if let Some(why) = &why {
                                source.push_str(&format!("; asking it failed: {why}"));
                            }
                            (source, answer)
                        }
                        None => {
                            out.push(format!(
                                "## {}: unknown\n{}",
                                target.name,
                                why.unwrap_or_else(|| {
                                    "No source and no mark: use action mark after a deployment."
                                        .into()
                                })
                            ));
                            continue;
                        }
                    }
                }
            };
            out.push(targets::report(
                &project,
                &target.name,
                &source,
                &answer,
                &wanted,
            ));
        }
        if out.is_empty() {
            return Err("There is no target of that name.".into());
        }
        Ok(out.join("\n\n"))
    }

    /// Asks the target itself. `Ok(None)` for a target that is only marked by hand.
    async fn ask_target(
        &self,
        call: &ToolCall,
        target: &targets::Target,
        cancel: &CancellationToken,
    ) -> Result<Option<(String, targets::Answer)>, String> {
        let unread = || "its answer holds no commit or version".to_string();
        if let Some(command) = &target.command {
            // As the agent's own shell call would run: allowed, or asked.
            if !self
                .command_allowed(command, "Ask a target for its version", true, cancel)
                .await
            {
                return Err(format!("`{command}` was not allowed to run"));
            }
            let hook = henia_protocol::Hook {
                event: HookEvent::TurnEnd,
                command: command.clone(),
                timeout_secs: 60,
                matcher: None,
                enabled: true,
            };
            let project = PathBuf::from(self.info().project_path);
            let outcome = hooks::run(
                &hook,
                HookEvent::TurnEnd,
                &project,
                &Default::default(),
                &self.sandbox(),
                cancel,
            )
            .await;
            if !outcome.ok {
                return Err(format!("`{command}` failed"));
            }
            let answer = targets::parse(&outcome.output).ok_or_else(unread)?;
            return Ok(Some((format!("`{command}`"), answer)));
        }
        if let Some(url) = &target.url {
            self.allow_web(call, url, "Ask a target for its version")
                .await?;
            let allow_local = web::settings(&self.shared.store).allow_local;
            let page = web::fetch(url, allow_local, Some(20_000)).await?;
            let answer = targets::parse(&page.text).ok_or_else(unread)?;
            return Ok(Some((url.clone(), answer)));
        }
        let version = |v: &str| targets::Answer {
            version: Some(v.to_string()),
            ..Default::default()
        };
        match target.builtin.as_deref() {
            Some(targets::HENIA_APP) => Ok(Some((
                "this running Henia".into(),
                version(env!("CARGO_PKG_VERSION")),
            ))),
            Some(targets::HENIA_OFFICE) => {
                // The oldest module among the servers is what "Office has".
                let mut found: Vec<(String, String)> = crate::spaces::profiles(&self.shared.store)?
                    .into_iter()
                    .filter_map(|space| {
                        let installed = self.shared.office_updates.get(&space.id).installed_version;
                        installed.map(|v| (v, space.name))
                    })
                    .collect();
                found.sort_by_key(|(v, _)| {
                    v.split(['.', '-', '+'])
                        .map(|p| p.parse::<u32>().unwrap_or(0))
                        .collect::<Vec<_>>()
                });
                let Some((oldest, space)) = found.first() else {
                    return Err(
                        "no Office server told its module version since Henia started (open the workspace first)"
                            .into(),
                    );
                };
                Ok(Some((
                    format!("the module of the workspace \"{space}\""),
                    version(oldest),
                )))
            }
            _ => Ok(None),
        }
    }
}
