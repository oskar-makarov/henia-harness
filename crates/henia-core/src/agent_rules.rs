//! The session's side of rules, the project card, knowledge, styles, the task scope and
//! hooks. agent.rs calls in at a few places only: the prompt blocks, before and after a tool
//! runs, in `authorize` for the scope, and where a turn ends.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};

use henia_protocol::{
    Event, HookEvent, PermissionDecision, PermissionKind, PermissionMode, PermissionRequest,
    PromptBlock, ScopeBreach, SessionState, TaskScope, ToolCall, ToolResult,
};
use serde_json::Value;
use similar::{ChangeTag, TextDiff};
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

use super::{lock, new_id, Session, STOPPED};
use crate::hooks;
use crate::rules::{self, Rule};
use crate::tools::{Tool, ToolKind};

/// Glob rules already attached in a session, by session id. Kept for the life of the core:
/// after a restart a rule may be attached once more, which does no harm.
static ATTACHED: LazyLock<Mutex<HashMap<String, HashSet<String>>>> =
    LazyLock::new(Default::default);
/// Rules read lately, by project and what changes them.
type RulesCache = HashMap<String, (std::time::Instant, Vec<Rule>)>;
static RULES: LazyLock<Mutex<RulesCache>> = LazyLock::new(Default::default);
const RULES_FRESH: std::time::Duration = std::time::Duration::from_secs(3);
/// Workspace instructions an external agent's conversation got last, by session and
/// conversation. Kept for the life of the core: after a restart they go out once more.
static WORKSPACE_BRIEFED: LazyLock<Mutex<HashMap<String, String>>> =
    LazyLock::new(Default::default);

fn workspace_brief(key: &str, text: Option<String>) -> Option<String> {
    let text = text?;
    let hash = crate::prompt::sha256_hex(&text);
    let mut previous = lock(&WORKSPACE_BRIEFED);
    if previous.get(key) == Some(&hash) {
        return None;
    }
    previous.insert(key.into(), hash);
    Some(format!(
        "Current workspace instructions (replace earlier workspace instructions):\n{text}"
    ))
}

/// Lines a write or an edit changes: added plus removed.
pub(crate) fn edit_lines(root: &Path, name: &str, args: &Value) -> u32 {
    let Some(path) = args.get("path").and_then(Value::as_str) else {
        return 0;
    };
    let (path, _) = crate::tools::resolve(root, path);
    let changed = |a: &str, b: &str| {
        TextDiff::from_lines(a, b)
            .iter_all_changes()
            .filter(|c| c.tag() != ChangeTag::Equal)
            .count() as u32
    };
    let text = |key: &str| args.get(key).and_then(Value::as_str).unwrap_or_default();
    match name {
        "write_file" => {
            let old = std::fs::read_to_string(&path).unwrap_or_default();
            changed(
                &old.replace("\r\n", "\n"),
                &text("content").replace("\r\n", "\n"),
            )
        }
        "edit_file" => {
            let times = if args.get("replace_all").and_then(Value::as_bool) == Some(true) {
                let file = std::fs::read_to_string(&path).unwrap_or_default();
                file.matches(text("old_string")).count().max(1) as u32
            } else {
                1
            };
            changed(text("old_string"), text("new_string")) * times
        }
        _ => 0,
    }
}

/// A path relative to the project with `/`, or `None` outside it.
fn relative(root: &Path, path: &str) -> Option<String> {
    let (full, inside) = crate::tools::resolve(root, path);
    if !inside {
        return None;
    }
    full.strip_prefix(root)
        .ok()
        .map(|r| r.to_string_lossy().replace('\\', "/"))
}

/// The scope made wider so that this edit fits.
pub(crate) fn widen(scope: &TaskScope, rel: Option<&str>, breach: &ScopeBreach) -> TaskScope {
    let mut scope = scope.clone();
    if breach.outside {
        if let Some(rel) = rel {
            // The folder as it is: a name with `*` or `[` stays a name, not a pattern.
            let glob = match rel.rsplit_once('/') {
                Some((dir, _)) => format!("{}/**", globset::escape(dir)),
                None => globset::escape(rel),
            };
            if !scope.globs.contains(&glob) {
                scope.globs.push(glob);
            }
        }
    }
    if let Some(limit) = scope.max_changed_lines {
        scope.max_changed_lines = Some(limit.max(breach.used + breach.lines));
    }
    scope
}

impl Session {
    fn project_path(&self) -> PathBuf {
        PathBuf::from(lock(&self.data).info.project_path.clone())
    }

    /// How this session's commands are isolated.
    pub(crate) fn sandbox(&self) -> crate::sandbox::Sandbox {
        let project = self.project_path();
        self.shared
            .sandbox_in(&project.to_string_lossy(), &project, &self.id)
    }

    /// Every rule of the project as the prompt uses them.
    /// Read again at most every few seconds: a turn asks for them with every request and
    /// every read, and a large project takes a while to walk.
    pub(crate) fn rules(&self, project: &Path, base: &str) -> Vec<Rule> {
        let home = crate::inventory::Roots::system().map(|r| r.home);
        let off = rules::disabled(&self.shared.store, &project.display().to_string());
        let key = format!(
            "{}|{}|{}|{}",
            project.display(),
            home.as_deref()
                .map(|h| h.display().to_string())
                .unwrap_or_default(),
            rules::sha256(base),
            off.join("|")
        );
        let mut cache = lock(&RULES);
        if let Some((at, rules)) = cache.get(&key) {
            if at.elapsed() < RULES_FRESH {
                return rules.clone();
            }
        }
        let found = rules::discover(project, home.as_deref(), base, &off);
        cache.retain(|_, (at, _)| at.elapsed() < RULES_FRESH);
        cache.insert(key, (std::time::Instant::now(), found.clone()));
        found
    }

    /// Blocks after the base prompt: rules, the card, knowledge and the style.
    pub(crate) fn project_blocks(&self, project: &Path, base: &str) -> Vec<PromptBlock> {
        let store = &self.shared.store;
        let path = project.display().to_string();
        let style = lock(&self.data).info.style.clone();
        [
            rules::block(&self.rules(project, base)),
            crate::card::block(store, &path),
            crate::knowledge::block(store, &path),
            self.promises_block(&path),
            crate::styles::block(store, style.as_deref()),
        ]
        .into_iter()
        .flatten()
        .collect()
    }

    /// What an external agent does not know by itself: the project's rules it does not
    /// read on its own, the card, knowledge and the style. The rule files a CLI reads itself
    /// (CLAUDE.md for Claude Code, AGENTS.md for Codex, GEMINI.md for Gemini, with the
    /// user's global one of each) are left out: sent again they cost tokens on every turn
    /// of the conversation.
    fn agent_blocks(&self, project: &Path) -> Vec<String> {
        let store = &self.shared.store;
        let path = project.display().to_string();
        let info = self.info();
        let own = rules::read_by_agent(info.engine.agent_id.as_deref().unwrap_or_default());
        let rules: Vec<Rule> = self
            .rules(project, "")
            .into_iter()
            .filter(|r| !own.contains(&r.file.format))
            .collect();
        [
            rules::block(&rules),
            crate::card::block(store, &path),
            crate::knowledge::block(store, &path),
            // Only with Henia's tools can the agent record a check.
            (info.engine.henia_tools == Some(true))
                .then(|| crate::promises::block(store, &path, "henia_promises"))
                .flatten(),
            crate::styles::block(store, info.style.as_deref()),
        ]
        .into_iter()
        .flatten()
        .map(|b| b.text)
        .collect()
    }

    /// The setting that holds the agent conversation that got the brief: a conversation is
    /// briefed once, also across a restart of Henia and a failed or limited prompt.
    fn briefed_key(&self) -> String {
        format!("agent_briefed:{}", self.id)
    }

    /// A new native conversation of the agent knows nothing yet: it gets the brief again.
    pub(super) fn fresh_agent_conversation(&self) {
        let _ = self.shared.store.set_setting(&self.briefed_key(), None);
        let prefix = format!("{}:", self.id);
        lock(&WORKSPACE_BRIEFED).retain(|key, _| !key.starts_with(&prefix));
    }

    /// Current project rules, knowledge, card and style before the first native prompt.
    pub(crate) fn brief_agent(&self, acp_session: &str, text: String) -> String {
        let key = self.briefed_key();
        let first = self.shared.store.setting(&key).ok().flatten().as_deref() != Some(acp_session);
        if first {
            let _ = self.shared.store.set_setting(&key, Some(acp_session));
        }
        let project = self.project_path().display().to_string();
        let mut parts: Vec<String> = if first {
            self.agent_blocks(Path::new(&project))
        } else {
            Vec::new()
        };
        // Repeat for each task, including loaded native conversations and retries.
        parts.push(crate::prompt::PROCESS_CLEANUP_REMINDER.into());
        if let Some(rules) = workspace_brief(
            &format!("{}:{acp_session}", self.id),
            crate::prompt::workspace_rules().map(|(_, text)| text),
        ) {
            parts.push(rules);
        }
        if first && self.info().engine.henia_tools == Some(true) {
            parts.push("Skills are loaded on demand. Use henia_search_skills to find a relevant skill by topic or name, then henia_load_skill with its id. A user-selected /skill is an explicit request to load that skill. Do not load unrelated skills.".into());
            parts.push("When delegating work, use Henia's henia_delegate MCP tool instead of the engine's built-in subagents. Omit mode to follow the user's delegation setting. Henia manages isolated copies, engine/model choices, child reports and integration.".into());
            if self.info().parent_id.is_some() {
                parts.push(format!("Your isolated workspace root is {project}. Use explicit absolute paths or change directory inside each shell command if its cwd argument is ignored. A plain copy may have no .git: this does not prevent authorized edits. Restore missing project dependencies in this copy when needed. Fix routine command errors and continue instead of ending with a promise to restart. For a real blocker call henia_sessions with action report and text describing the exact error; then continue work that is not blocked."));
            }
        }
        if parts.is_empty() {
            return text;
        }
        format!(
            "<context from Henia>\n{}\n</context from Henia>\n\n{text}",
            parts.join("\n\n")
        )
    }

    /// Scope: `Ok(false)` when the edit is within it (or there is none), `Ok(true)` when the
    /// user allowed it past the scope, `Err` when they kept the scope. Plan mode refuses
    /// edits anyway, so it never asks here. The normal permission check still follows.
    pub(crate) async fn scope_gate(
        &self,
        tool: &dyn Tool,
        call: &ToolCall,
        args: &Value,
        cancel: &CancellationToken,
    ) -> Result<bool, String> {
        let (scope, mode) = {
            let data = lock(&self.data);
            (data.info.scope.clone(), data.info.permission_mode)
        };
        let Some(scope) = scope else { return Ok(false) };
        if tool.kind() != ToolKind::Edit || mode == PermissionMode::Plan {
            return Ok(false);
        }
        let root = self.project_path();
        let path = args.get("path").and_then(Value::as_str).map(str::to_string);
        let rel = path.as_deref().and_then(|p| relative(&root, p));
        let lines = edit_lines(&root, &call.name, args);
        let Some(breach) = crate::permissions::check_scope(&scope, rel.as_deref(), lines) else {
            return Ok(false);
        };
        let request = PermissionRequest {
            request_id: new_id(),
            call_id: call.id.clone(),
            tool: call.name.clone(),
            kind: PermissionKind::Scope,
            command: None,
            path,
            paths: Vec::new(),
            paths_incomplete: false,
            can_always: true,
            title: None,
            scope: Some(breach.clone()),
            secret: None,
            removal: None,
        };
        let (answer, answered) = oneshot::channel();
        lock(&self.data).pending = Some((request.clone(), answer));
        self.set_state(SessionState::WaitingForUser, None);
        self.emit(Event::PermissionRequested { request });
        let decision = tokio::select! {
            decision = answered => decision.ok(),
            _ = cancel.cancelled() => None,
        };
        lock(&self.data).pending = None;
        self.set_state(SessionState::Running, None);
        match decision {
            None => Err(STOPPED.into()),
            Some(PermissionDecision::AllowOnce) | Some(PermissionDecision::Modify { .. }) => {
                Ok(true)
            }
            Some(PermissionDecision::AllowAlways { .. }) => {
                let wider = widen(&scope, rel.as_deref(), &breach);
                self.update_info(|info| info.scope = Some(wider));
                Ok(true)
            }
            Some(PermissionDecision::Deny) => Err(
                "The user kept the task scope: this edit is outside it. Stay within the scope or ask the user to widen it."
                    .into(),
            ),
        }
    }

    pub(crate) fn set_scope(&self, scope: Option<TaskScope>) {
        self.update_info(|info| info.scope = scope);
    }

    pub(crate) fn set_style(&self, style: Option<String>) {
        self.update_info(|info| info.style = style);
    }

    /// Lines the next edit changes, while the session has a scope that counts them.
    pub(crate) fn scope_lines(&self, tool: &dyn Tool, args: &Value) -> Option<u32> {
        let counts = lock(&self.data).info.scope.is_some();
        (counts && tool.kind() == ToolKind::Edit)
            .then(|| edit_lines(&self.project_path(), tool.name(), args))
    }

    fn count_lines(&self, lines: u32) {
        if lines > 0 {
            self.update_info(|info| {
                if let Some(scope) = info.scope.as_mut() {
                    scope.changed_lines += lines;
                }
            });
        }
    }

    async fn run_hooks(
        &self,
        event: HookEvent,
        tool: Option<&str>,
        ctx: hooks::Context,
        cancel: &CancellationToken,
    ) -> Vec<(String, hooks::Outcome)> {
        let project = self.project_path();
        let list = hooks::active(
            &self.shared.store,
            &project.display().to_string(),
            event,
            tool,
        );
        let sandbox = self.sandbox();
        let mut out = Vec::new();
        for hook in list {
            if cancel.is_cancelled() {
                break;
            }
            let outcome = hooks::run(&hook, event, &project, &ctx, &sandbox, cancel).await;
            let blocking = matches!(event, HookEvent::BeforeTool | HookEvent::BeforeCommit);
            self.emit(Event::HookRan {
                id: new_id(),
                event,
                command: hook.command.clone(),
                blocked: blocking && !outcome.ok,
                output: outcome.output.clone(),
                exit_code: outcome.exit_code,
                timed_out: outcome.timed_out,
            });
            let stop = blocking && !outcome.ok;
            out.push((hook.command, outcome));
            if stop {
                break;
            }
        }
        out
    }

    /// Hooks before a call runs, and before a commit. `Err` carries the reason it may not.
    pub(crate) async fn hooks_before(
        &self,
        tool: &dyn Tool,
        call: &ToolCall,
        args: &Value,
        cancel: &CancellationToken,
    ) -> Result<(), String> {
        // The plan and a proposed decision touch nothing outside the session.
        if tool.kind() == ToolKind::Internal {
            return Ok(());
        }
        let file = args.get("path").and_then(Value::as_str).map(str::to_string);
        let ctx = hooks::Context {
            tool: Some(call.name.clone()),
            file,
            input: Some(call.arguments.clone()),
            env: Vec::new(),
        };
        let mut events = vec![HookEvent::BeforeTool];
        if args
            .get("command")
            .and_then(Value::as_str)
            .is_some_and(hooks::is_commit)
        {
            events.push(HookEvent::BeforeCommit);
        }
        for event in events {
            for (command, outcome) in self
                .run_hooks(event, Some(&call.name), ctx.clone(), cancel)
                .await
            {
                if !outcome.ok {
                    let why = if outcome.output.is_empty() {
                        "it gave no reason".to_string()
                    } else {
                        outcome.output
                    };
                    return Err(format!(
                        "A hook of the project refused this call (`{command}`): {why}"
                    ));
                }
            }
        }
        Ok(())
    }

    /// After a call ran: count the scope, run the edit hooks and attach the rules for the
    /// file. Notes for the model go at the end of the result.
    pub(crate) async fn after_tool(
        &self,
        tool: &dyn Tool,
        path: Option<String>,
        lines: Option<u32>,
        result: &mut ToolResult,
        cancel: &CancellationToken,
    ) {
        let mut notes = Vec::new();
        if tool.kind() == ToolKind::Edit {
            self.count_lines(lines.unwrap_or(0));
            let ctx = hooks::Context {
                tool: Some(tool.name().to_string()),
                file: path.clone(),
                input: None,
                env: Vec::new(),
            };
            for (command, outcome) in self
                .run_hooks(HookEvent::AfterEdit, Some(tool.name()), ctx, cancel)
                .await
            {
                if !outcome.ok || !outcome.output.is_empty() {
                    let status = if outcome.ok { "passed" } else { "failed" };
                    notes.push(format!(
                        "[Hook `{command}` {status} after the edit]\n{}",
                        outcome.output
                    ));
                }
            }
        }
        if let (Some(path), ToolKind::Read | ToolKind::Edit) = (&path, tool.kind()) {
            let root = self.project_path();
            if let Some(rel) = relative(&root, path) {
                let base = self.shared.base_prompt().unwrap_or_default();
                let all = self.rules(&root, &base);
                let mut attached = lock(&ATTACHED);
                let seen = attached.entry(self.id.clone()).or_default();
                for rule in rules::matching(&all, &rel, seen) {
                    notes.push(format!(
                        "[Project rule {} applies to this file]\n{}",
                        rule.file.display, rule.text
                    ));
                }
            }
        }
        if notes.is_empty() {
            return;
        }
        let note = notes.join("\n\n");
        match result {
            ToolResult::Text { text } | ToolResult::File { text, .. } => {
                text.push_str(&format!("\n\n{note}"));
            }
            ToolResult::Diff { diff, .. } => diff.push_str(&format!("\n\n{note}")),
            ToolResult::Command { output, .. } => output.push_str(&format!("\n\n{note}")),
            _ => {}
        }
    }

    /// End-of-turn hooks, then the done gate. A failure gives the text the agent gets to
    /// go on with, at most `TURN_END_RETRIES` times in one turn for the hooks and the
    /// project's number of attempts for the gate.
    pub(crate) async fn turn_end_hooks(
        &self,
        rounds: &mut u32,
        cancel: &CancellationToken,
    ) -> Option<String> {
        let results = self
            .run_hooks(HookEvent::TurnEnd, None, hooks::Context::default(), cancel)
            .await;
        if cancel.is_cancelled() {
            return None;
        }
        let failed: Vec<String> = results
            .into_iter()
            .filter(|(_, o)| !o.ok)
            .map(|(command, o)| format!("`{command}` failed:\n{}", o.output))
            .collect();
        if failed.is_empty() || *rounds >= hooks::TURN_END_RETRIES {
            // The hooks are green or gave up: the done gate's own checks come next.
            return self.done_gate(cancel).await;
        }
        *rounds += 1;
        Some(format!(
            "[Henia: the project's end-of-turn hooks failed. Fix the cause, then finish.]\n\n{}",
            failed.join("\n\n")
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn external_agents_receive_new_workspace_rules_without_repeating_unchanged_context() {
        let key = crate::new_id();
        assert!(workspace_brief(&key, None).is_none());
        assert!(workspace_brief(&key, Some("Production: main".into()))
            .unwrap()
            .contains("Production: main"));
        assert!(workspace_brief(&key, Some("Production: main".into())).is_none());
        let updated = workspace_brief(&key, Some("Production: release".into())).unwrap();
        assert!(updated.contains("replace earlier"));
        assert!(updated.contains("Production: release"));
        assert!(!updated.contains("Production: main"));
        assert!(
            workspace_brief(&format!("other:{key}"), Some("Production: release".into())).is_some()
        );
    }

    #[test]
    fn lines_of_writes_and_edits() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.txt"), "one\ntwo\nthree\n").unwrap();
        let write = json!({"path": "a.txt", "content": "one\n2\nthree\nfour\n"});
        assert_eq!(edit_lines(dir.path(), "write_file", &write), 3);
        let new = json!({"path": "b.txt", "content": "x\ny\n"});
        assert_eq!(edit_lines(dir.path(), "write_file", &new), 2);
        let edit = json!({"path": "a.txt", "old_string": "two", "new_string": "2\n2b"});
        assert_eq!(edit_lines(dir.path(), "edit_file", &edit), 3);
        std::fs::write(dir.path().join("c.txt"), "x x x").unwrap();
        let all =
            json!({"path": "c.txt", "old_string": "x", "new_string": "y", "replace_all": true});
        assert_eq!(edit_lines(dir.path(), "edit_file", &all), 6);
    }

    #[test]
    fn widening_takes_the_folder_and_the_lines() {
        let scope = TaskScope {
            globs: vec!["src/**".into()],
            max_changed_lines: Some(50),
            changed_lines: 45,
        };
        let breach = ScopeBreach {
            outside: true,
            lines: 10,
            used: 45,
            limit: Some(50),
        };
        let wider = widen(&scope, Some("docs/guide/a.md"), &breach);
        assert_eq!(wider.globs, ["src/**", "docs/guide/**"]);
        assert_eq!(wider.max_changed_lines, Some(55));
        let root = widen(&scope, Some("README.md"), &breach);
        assert_eq!(root.globs, ["src/**", "README.md"]);
    }
}
