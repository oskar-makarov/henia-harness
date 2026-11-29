//! The agent's browser tools: navigate, click, type, screenshot and read_text. Each site
//! the agent opens or acts on needs the user's permission, once or always; the agent never
//! types a password and stays out while the user has control.

use std::sync::Arc;

use henia_protocol::{
    BrowserControl, BrowserPoint, PermissionDecision, PermissionKind, PermissionMode,
    PermissionRequest, ToolCall, ToolResult,
};
use henia_provider::ToolDef;
use serde_json::{json, Value};

use super::Session;
use crate::browser;

pub(super) const NAMES: [&str; 5] = [
    "browser_navigate",
    "browser_click",
    "browser_type",
    "browser_screenshot",
    "browser_read_text",
];

pub(super) fn defs() -> Vec<ToolDef> {
    let def = |name: &str, description: &str, parameters: Value| ToolDef {
        name: name.into(),
        description: description.into(),
        parameters,
    };
    vec![
        def(
            NAMES[0],
            "Open a web address in the embedded browser. Each site needs the user's permission.",
            json!({ "type": "object", "properties": { "url": { "type": "string" } }, "required": ["url"] }),
        ),
        def(
            NAMES[1],
            "Click on the page, at a point of the last frame (x, y in page pixels) or on the element a CSS selector finds.",
            json!({ "type": "object", "properties": {
                "x": { "type": "number" }, "y": { "type": "number" }, "selector": { "type": "string" }
            } }),
        ),
        def(
            NAMES[2],
            "Type text into the focused field, optionally pressing Enter. Never passwords: ask the user to sign in.",
            json!({ "type": "object", "properties": {
                "text": { "type": "string" }, "submit": { "type": "boolean" }
            }, "required": ["text"] }),
        ),
        def(NAMES[3], "A frame of the page as it is now.", json!({ "type": "object", "properties": {} })),
        def(NAMES[4], "The visible text of the page.", json!({ "type": "object", "properties": {} })),
    ]
}

impl Session {
    /// Asks for a site unless a rule decides. `Err` is the refusal for the model.
    pub(super) async fn allow_site(&self, call: &ToolCall, url: &str) -> Result<(), String> {
        let origin = browser::origin(url)
            .ok_or("Only http and https addresses can be opened by the agent.")?;
        match browser::site_rule(&self.shared.store, &origin) {
            Some(true) => return Ok(()),
            Some(false) => return Err(format!("The user does not allow the agent on {origin}.")),
            None => {}
        }
        let request = PermissionRequest {
            request_id: crate::new_id(),
            call_id: call.id.clone(),
            tool: call.name.clone(),
            kind: PermissionKind::Site,
            command: Some(origin.clone()),
            path: None,
            paths: Vec::new(),
            paths_incomplete: false,
            can_always: true,
            title: Some(format!("Let the agent use {origin} in the browser")),
            scope: None,
            secret: None,
        };
        match self.ask_user(request).await {
            Some(PermissionDecision::AllowOnce) => Ok(()),
            Some(PermissionDecision::AllowAlways { .. }) => {
                browser::set_site(&self.shared.store, &origin, Some(true))?;
                Ok(())
            }
            _ => Err(format!("The user did not allow the agent on {origin}.")),
        }
    }

    pub(super) async fn run_browser(self: &Arc<Self>, call: &ToolCall) -> (ToolResult, bool) {
        let failed = |text: String| (ToolResult::Text { text }, true);
        match self.browser_action(call).await {
            Ok(result) => (result, false),
            Err(error) => failed(error),
        }
    }

    async fn browser_action(self: &Arc<Self>, call: &ToolCall) -> Result<ToolResult, String> {
        let args: Value = serde_json::from_str(if call.arguments.trim().is_empty() {
            "{}"
        } else {
            &call.arguments
        })
        .map_err(|e| format!("The arguments are not valid JSON ({e})."))?;
        let browser = &self.shared.browser;
        // Checked again right before each input and before the page is read: the user may
        // take control while the agent waits for an answer.
        let still_agent = || {
            if browser.control() == BrowserControl::Human {
                Err::<(), String>(
                    "The user is controlling the browser now. Wait, or ask them to hand it back."
                        .into(),
                )
            } else {
                Ok(())
            }
        };
        still_agent()?;
        let acts = matches!(call.name.as_str(), "browser_click" | "browser_type");
        if acts && self.info().permission_mode == PermissionMode::Plan {
            return Err("The session is in plan mode (read only): no clicking or typing.".into());
        }
        browser.start(&self.shared).await?;
        browser.used_by(&self.id);
        let mut click = None;
        let mut text = None;
        match call.name.as_str() {
            "browser_navigate" => {
                let url = args["url"].as_str().ok_or("A url is needed.")?;
                self.allow_site(call, url).await?;
                browser.navigate(url).await?;
            }
            name => {
                // Acting on or reading a page needs its site's permission too: a link may
                // have led somewhere new.
                let current = browser.current_url().await?;
                if current != "about:blank" {
                    self.allow_site(call, &current).await?;
                }
                match name {
                    "browser_click" => {
                        let (x, y) = match (
                            args["x"].as_f64(),
                            args["y"].as_f64(),
                            args["selector"].as_str(),
                        ) {
                            (Some(x), Some(y), _) => (x, y),
                            (_, _, Some(selector)) => browser.locate(selector).await?,
                            _ => return Err("Give x and y, or a selector.".into()),
                        };
                        still_agent()?;
                        browser.click(x, y).await?;
                        click = Some(BrowserPoint { x, y });
                    }
                    "browser_type" => {
                        still_agent()?;
                        // Checked right before typing.
                        if browser.focus_is_secret().await? {
                            return Err("The focused field takes a password or a code. Only the user signs in: ask them to take control of the browser.".into());
                        }
                        browser
                            .type_text(args["text"].as_str().ok_or("Text is needed.")?)
                            .await?;
                        if args["submit"].as_bool() == Some(true) {
                            browser.key("Enter").await?;
                        }
                    }
                    _ => {}
                }
            }
        }
        // Where the action led: a redirect or a link may have left the allowed site. Nothing
        // of a page the user has not allowed is read or returned.
        let landed = browser.current_url().await?;
        if landed != "about:blank" {
            if let Err(refusal) = self.allow_site(call, &landed).await {
                let _ = browser.navigate("about:blank").await;
                return Err(refusal);
            }
        }
        still_agent()?;
        let mut read_from = None;
        if call.name == "browser_read_text" {
            let (url, read) = browser.read_text().await?;
            read_from = Some(url);
            text = Some(read);
        }
        let page = browser.page().await?;
        // What was read must come from the site that was allowed.
        let allowed = browser::origin(&landed);
        let moved = [Some(&page.url), read_from.as_ref()]
            .into_iter()
            .flatten()
            .any(|url| url != "about:blank" && browser::origin(url) != allowed);
        if moved {
            let _ = browser.navigate("about:blank").await;
            return Err(
                "The page moved to another site while it was read; nothing of it is returned."
                    .into(),
            );
        }
        let folder = self.shared.data_dir.join("browser").join(&self.id);
        std::fs::create_dir_all(&folder).map_err(|e| e.to_string())?;
        let path = folder.join(format!("{}.png", crate::new_id()));
        std::fs::write(&path, &page.png).map_err(|e| e.to_string())?;
        Ok(ToolResult::Browser {
            url: page.url,
            title: page.title,
            frame_path: Some(path.display().to_string()),
            width: page.width,
            height: page.height,
            click,
            text,
        })
    }
}

impl Session {
    /// Computer Use: each action asks unless the user allowed it always for the project.
    pub(super) async fn run_computer(self: &Arc<Self>, call: &ToolCall) -> (ToolResult, bool) {
        let failed = |text: String| (ToolResult::Text { text }, true);
        if !crate::computer::status(&self.shared.store).enabled {
            return failed("Computer Use is off.".into());
        }
        let args: Value = match serde_json::from_str(&call.arguments) {
            Ok(args) => args,
            Err(e) => return failed(format!("The arguments are not valid JSON ({e}).")),
        };
        let action = args["action"].as_str().unwrap_or_default().to_string();
        let info = self.info();
        let rule = format!("tool:{}", crate::computer::NAME);
        let rules = self
            .shared
            .store
            .rules(&info.project_path)
            .unwrap_or_default();
        let allowed = match info.permission_mode {
            PermissionMode::FullAccess => true,
            PermissionMode::Plan if action != "screenshot" => {
                return failed("The session is in plan mode (read only).".into())
            }
            _ if rules.iter().any(|r| r.trim() == rule) => true,
            _ => {
                // Exactly what will be done, with nothing cut: line breaks show as \n.
                let number = |key: &str| args[key].as_i64().unwrap_or_default();
                let shown = match action.as_str() {
                    "type" => {
                        let text = args["text"].as_str().unwrap_or_default();
                        if text.chars().count() > 500 {
                            return failed(
                                "Type at most 500 characters at a time, so the user can read all of it."
                                    .into(),
                            );
                        }
                        format!("type {text:?}")
                    }
                    "key" => format!("press {}", args["key"].as_str().unwrap_or_default()),
                    "click" | "double_click" => {
                        format!("{action} at {},{}", number("x"), number("y"))
                    }
                    "scroll" => format!(
                        "scroll at {},{} by {}",
                        number("x"),
                        number("y"),
                        args["delta"].as_i64().unwrap_or(-3)
                    ),
                    other => other.to_string(),
                };
                let request = PermissionRequest {
                    request_id: crate::new_id(),
                    call_id: call.id.clone(),
                    tool: call.name.clone(),
                    kind: PermissionKind::Tool,
                    command: Some(format!("computer: {shown}")),
                    path: None,
                    paths: Vec::new(),
                    paths_incomplete: false,
                    can_always: true,
                    title: Some("Use the screen, mouse and keyboard of this computer".into()),
                    scope: None,
                    secret: None,
                };
                match self.ask_user(request).await {
                    Some(PermissionDecision::AllowOnce) => true,
                    Some(PermissionDecision::AllowAlways { .. }) => {
                        let _ = self.shared.store.add_rule(&info.project_path, &rule);
                        true
                    }
                    _ => false,
                }
            }
        };
        if !allowed {
            return failed("The user did not allow this action.".into());
        }
        let folder = self.shared.data_dir.join("screen").join(&self.id);
        if let Err(e) = std::fs::create_dir_all(&folder) {
            return failed(e.to_string());
        }
        let path = folder.join(format!("{}.png", crate::new_id()));
        match crate::computer::act(&args, &path).await {
            Ok((width, height)) => (
                ToolResult::Browser {
                    url: "screen".into(),
                    title: "Screen".into(),
                    frame_path: Some(path.display().to_string()),
                    width,
                    height,
                    click: match (args["x"].as_f64(), args["y"].as_f64()) {
                        (Some(x), Some(y)) if action.contains("click") => {
                            Some(BrowserPoint { x, y })
                        }
                        _ => None,
                    },
                    text: None,
                },
                false,
            ),
            Err(error) => failed(error),
        }
    }
}
