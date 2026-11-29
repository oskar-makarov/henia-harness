//! `web_fetch` and `web_search` in a session. Both send something out of the computer
//! (an address, a query), so they ask the user in every mode but full access, unless the
//! user allowed the tool always in this project. Plan mode asks too: the tools read, they
//! change nothing. The `auto` mode does not judge them: what leaves the computer is the
//! user's call.

use std::sync::Arc;

use henia_protocol::{
    PermissionDecision, PermissionKind, PermissionMode, PermissionRequest, SecretInfo, ToolCall,
    ToolResult, WebSearchProvider,
};
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use super::{parse_arguments, Session, STOPPED};
use crate::{new_id, web};

impl Session {
    pub(super) async fn run_web(
        self: &Arc<Self>,
        call: &ToolCall,
        secrets: &[SecretInfo],
        cancel: &CancellationToken,
    ) -> (ToolResult, bool) {
        let result = tokio::select! {
            result = self.web_action(call, secrets) => result,
            _ = cancel.cancelled() => Err(STOPPED.into()),
        };
        match result {
            Ok(text) => (ToolResult::Text { text }, false),
            Err(text) => (ToolResult::Text { text }, true),
        }
    }

    async fn web_action(
        self: &Arc<Self>,
        call: &ToolCall,
        secrets: &[SecretInfo],
    ) -> Result<String, String> {
        let args = parse_arguments(&call.arguments)
            .map_err(|e| format!("The arguments are not valid JSON ({e})."))?;
        let text = |name: &str| {
            args[name]
                .as_str()
                .map(str::trim)
                .filter(|v| !v.is_empty())
                .map(str::to_string)
                .ok_or(format!("`{name}` is needed."))
        };
        let number = |name: &str| args[name].as_u64().map(|n| n as usize);
        let settings = web::settings(&self.shared.store);
        if call.name == web::FETCH {
            let url = text("url")?;
            self.allow_web(call, &url, "Fetch a web page").await?;
            let mut address = Value::String(url);
            self.reveal_args(&call.name, &mut address, secrets);
            let url = address.as_str().unwrap_or_default().to_string();
            let page = web::fetch(&url, settings.allow_local, number("max_chars")).await?;
            return Ok(page.for_model());
        }
        let query = text("query")?;
        let count = number("count").unwrap_or(8).clamp(1, 20) as u32;
        let status = web::status(&self.shared);
        let provider = status.settings.search_provider.ok_or(
            "Web search is off. The user can choose a search provider in Settings, Internet.",
        )?;
        self.allow_web(call, &query, "Search the web").await?;
        let key = |id: &str| {
            self.shared
                .secrets
                .get(id)
                .filter(|k| !k.is_empty())
                .ok_or("The search provider's API key is missing. The user can add it in Settings, Internet.")
        };
        let (name, hits) = match provider {
            WebSearchProvider::Venice => {
                let id = status
                    .venice_provider_id
                    .ok_or("No Venice provider is connected for web search.")?;
                let (provider, _) = self.shared.provider(&id)?;
                let answer: Value = provider
                    .web_search(&query, count)
                    .await
                    .map_err(|e| e.to_string())?;
                ("Venice", web::venice_hits(&answer))
            }
            WebSearchProvider::Brave => (
                "Brave Search",
                web::search_brave(web::BRAVE_URL, &key(web::BRAVE_KEY)?, &query, count).await?,
            ),
            WebSearchProvider::Tavily => (
                "Tavily",
                web::search_tavily(web::TAVILY_URL, &key(web::TAVILY_KEY)?, &query, count).await?,
            ),
        };
        Ok(web::format_hits(name, &query, &hits))
    }

    /// Asks for a web call unless full access or an "always" rule allows it.
    pub(super) async fn allow_web(
        &self,
        call: &ToolCall,
        target: &str,
        title: &str,
    ) -> Result<(), String> {
        let info = self.info();
        let rule = format!("tool:{}", call.name);
        let rules = self
            .shared
            .store
            .rules(&info.project_path)
            .unwrap_or_default();
        if info.permission_mode == PermissionMode::FullAccess
            || rules.iter().any(|r| r.trim() == rule)
        {
            return Ok(());
        }
        let request = PermissionRequest {
            request_id: new_id(),
            call_id: call.id.clone(),
            tool: call.name.clone(),
            kind: PermissionKind::Internet,
            command: Some(target.chars().take(2000).collect()),
            path: None,
            paths: Vec::new(),
            paths_incomplete: false,
            can_always: true,
            title: Some(title.into()),
            scope: None,
            secret: None,
        };
        match self.ask_user(request).await {
            Some(PermissionDecision::AllowOnce) | Some(PermissionDecision::Modify { .. }) => Ok(()),
            Some(PermissionDecision::AllowAlways { .. }) => {
                let _ = self.shared.store.add_rule(&info.project_path, &rule);
                Ok(())
            }
            None => Err(STOPPED.into()),
            Some(PermissionDecision::Deny) => Err("The user did not allow this action.".into()),
        }
    }
}
