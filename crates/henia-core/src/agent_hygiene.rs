//! The session's side of the hygiene tools: what it left running, and the delete rehearsal.

use std::path::PathBuf;
use std::sync::Arc;

use henia_protocol::{PermissionMode, ToolCall, ToolResult};
use henia_provider::ToolDef;
use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;

use super::Session;
use crate::{footprint, removal};

pub(super) const FOOTPRINT: &str = "session_footprint";
pub(super) const REHEARSE: &str = "rehearse_delete";
pub(super) const NAMES: [&str; 2] = [FOOTPRINT, REHEARSE];

pub(super) fn defs() -> Vec<ToolDef> {
    vec![
        ToolDef {
            name: FOOTPRINT.into(),
            description: "What this session and its subagents left running (processes with \
                          their children and listening ports, such as dev servers and headless \
                          browsers) and their temporary files. action stop ends the processes \
                          named in `pids`, or without it everything listed and removes the \
                          temporary files. Check before you finish a task that started something."
                .into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "action": { "type": "string", "enum": ["list", "stop"] },
                    "pids": { "type": "array", "items": { "type": "integer" } }
                }
            }),
        },
        ToolDef {
            name: REHEARSE.into(),
            description: "Before deleting a folder: how many files and megabytes would go, what \
                          git cannot restore, and folder links (junctions, symlinks) that lead \
                          out of it. Deletes nothing."
                .into(),
            parameters: json!({
                "type": "object",
                "properties": { "path": { "type": "string" } },
                "required": ["path"]
            }),
        },
    ]
}

impl Session {
    pub(super) async fn run_hygiene(
        self: &Arc<Self>,
        call: &ToolCall,
        cancel: &CancellationToken,
    ) -> (ToolResult, bool) {
        match self.hygiene(call, cancel).await {
            Ok(text) => (ToolResult::Text { text }, false),
            Err(text) => (ToolResult::Text { text }, true),
        }
    }

    async fn hygiene(
        self: &Arc<Self>,
        call: &ToolCall,
        cancel: &CancellationToken,
    ) -> Result<String, String> {
        let mut args: Value = serde_json::from_str(if call.arguments.trim().is_empty() {
            "{}"
        } else {
            &call.arguments
        })
        .map_err(|e| format!("The arguments are not valid JSON ({e})."))?;
        let blocking = |e: tokio::task::JoinError| e.to_string();
        if call.name == REHEARSE {
            let written = args["path"].as_str().ok_or("Give `path`.")?.to_string();
            // A look at a folder: outside the project it is asked about like any read.
            let read = self
                .shared
                .tools
                .get("list_dir")
                .ok_or("The folder cannot be read.")?;
            self.authorize(read, call, &mut args, cancel).await?;
            let project = PathBuf::from(self.info().project_path);
            let (path, _) = crate::tools::resolve(&project, &written);
            return tokio::task::spawn_blocking(move || removal::rehearse_path(&path))
                .await
                .map_err(blocking)?
                .map(|preview| removal::describe(&preview))
                .ok_or_else(|| format!("There is nothing at {written}."));
        }
        let ids = footprint::family(&self.shared, &self.id);
        let app_open = self.shared.eyes.owner().is_some_and(|s| ids.contains(&s));
        match args["action"].as_str().unwrap_or("list") {
            "list" => tokio::task::spawn_blocking(move || footprint::report(&ids, app_open))
                .await
                .map_err(blocking),
            "stop" => {
                if self.info().permission_mode == PermissionMode::Plan {
                    return Err("The session is in plan mode (read only).".into());
                }
                let pids: Option<Vec<u32>> = args["pids"].as_array().map(|list| {
                    list.iter()
                        .filter_map(|v| v.as_u64().and_then(|n| u32::try_from(n).ok()))
                        .collect()
                });
                let all = pids.is_none();
                let done =
                    tokio::task::spawn_blocking(move || footprint::stop(&ids, pids.as_deref()))
                        .await
                        .map_err(blocking)?;
                if all && app_open {
                    self.shared.eyes.close().await;
                }
                Ok(done)
            }
            other => Err(format!("Unknown action `{other}`: use list or stop.")),
        }
    }
}
