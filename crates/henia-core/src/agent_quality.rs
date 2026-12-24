//! The session's side of the quality tools: visual baselines and comparisons, the app's
//! log, the shared board, and the done gate at the end of a turn.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Instant;

use henia_protocol::{
    AppTheme, BoardPostKind, Event, GateCheck, GateCheckKind, GateRun, HookEvent, PermissionMode,
    ToolCall, ToolResult, UiSeverity, VisualState,
};
use henia_provider::ToolDef;
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use super::evidence_side::Ended;
use super::{lock, new_id, Session};
use crate::{app_logs, board, gate, hooks, visual};

pub(super) const NAMES: [&str; 8] = [
    crate::review::FEEDBACK,
    visual::BASELINE,
    visual::COMPARE,
    app_logs::NAME,
    board::READ,
    board::POST,
    board::CLAIM,
    board::RELEASE,
];

pub(super) fn defs() -> Vec<ToolDef> {
    let mut out = vec![
        crate::review::feedback_def(),
        visual::baseline_def(),
        visual::compare_def(),
        app_logs::def(),
    ];
    out.extend(board::defs());
    out
}

/// What the gate knows of the turn in progress.
#[derive(Default)]
struct Turn {
    /// The repository's dirty files when the turn began; `None` outside git.
    snapshot: Option<gate::Snapshot>,
    /// Files Henia saw the agent change, relative to the project.
    edited: HashSet<String>,
    attempts: u32,
    failure: Option<String>,
    /// Claims the agent was already told about.
    warned: HashSet<String>,
}

/// The purpose of the requests a failed done gate sends the agent back for, in usage.
pub(crate) const GATE_PURPOSE: &str = "done gate";

static TURNS: LazyLock<Mutex<HashMap<String, Turn>>> = LazyLock::new(Default::default);

/// The sizes the owner checks on.
const GATE_SIZES: [(u32, u32); 2] = [(1920, 1080), (1100, 720)];

fn relative(root: &Path, path: &str) -> Option<String> {
    let (full, inside) = crate::tools::resolve(root, path);
    if !inside {
        return None;
    }
    full.strip_prefix(root)
        .ok()
        .map(|r| r.to_string_lossy().replace('\\', "/"))
}

impl Session {
    fn quality_root(&self) -> PathBuf {
        PathBuf::from(self.info().project_path)
    }

    fn author(&self) -> board::Author {
        let info = self.info();
        board::Author {
            session_id: self.id.clone(),
            title: if info.title.trim().is_empty() {
                "Untitled session".into()
            } else {
                info.title
            },
        }
    }

    // ---------------------------------------------------------------------------------
    // Tools

    pub(super) async fn run_quality(self: &Arc<Self>, call: &ToolCall) -> (ToolResult, bool) {
        match self.quality_action(call).await {
            Ok(result) => (result, false),
            Err(text) => (ToolResult::Text { text }, true),
        }
    }

    async fn quality_action(self: &Arc<Self>, call: &ToolCall) -> Result<ToolResult, String> {
        let args: Value = serde_json::from_str(if call.arguments.trim().is_empty() {
            "{}"
        } else {
            &call.arguments
        })
        .map_err(|e| format!("The arguments are not valid JSON ({e})."))?;
        let project = self.info().project_path;
        let text = |t: String| Ok(ToolResult::Text { text: t });
        match call.name.as_str() {
            crate::review::FEEDBACK => text(crate::review::feedback(
                &self.shared.store,
                &self.id,
                &args,
                self.info().permission_mode == PermissionMode::Plan,
            )?),
            visual::BASELINE | visual::COMPARE => self.visual(call, &args).await,
            app_logs::NAME => {
                let eyes = &self.shared.eyes;
                if !eyes.is_open().await {
                    return Err("No app is open: call app_open first.".into());
                }
                if eyes.owner().as_deref() != Some(self.id.as_str()) {
                    return Err(
                        "Another session has the app open: call app_open to open it in this one."
                            .into(),
                    );
                }
                let filter = app_logs::Filter::from_args(&args)?;
                let (entries, total) = eyes.logs.read(&filter);
                eyes.logs.mark_seen();
                Ok(ToolResult::AppLogs {
                    url: eyes.logs.url(),
                    entries,
                    total,
                })
            }
            board::READ => {
                let limit = args["limit"].as_u64().unwrap_or(30).clamp(1, 200) as usize;
                let view = board::view(&self.shared, &project);
                text(board::text(&view, &self.id, limit))
            }
            board::POST => {
                let kind = match args["kind"].as_str().unwrap_or("note") {
                    "done" => BoardPostKind::Done,
                    "handover" => BoardPostKind::Handover,
                    "note" => BoardPostKind::Note,
                    other => {
                        return Err(format!(
                            "`{other}` is not a kind: use done, note or handover."
                        ))
                    }
                };
                let root = self.quality_root();
                let paths = board::strings(&args, "paths")
                    .iter()
                    .map(|p| board::normalize(&root, p))
                    .collect();
                board::post(
                    &self.shared,
                    &project,
                    &self.author(),
                    kind,
                    args["text"].as_str().unwrap_or_default(),
                    paths,
                )?;
                text("Posted to the board.".into())
            }
            board::CLAIM => {
                let note = args["note"].as_str().map(str::to_string);
                let (claim, others) = board::claim(
                    &self.shared,
                    &project,
                    &self.author(),
                    board::strings(&args, "paths"),
                    note,
                )?;
                let mut out = format!("Claimed {} until your turn ends.", claim.paths.join(", "));
                for other in &others {
                    out.push_str(&format!(
                        "\nAlso claimed by the session \"{}\": {}{}. Coordinate with board_post before changing these.",
                        other.session_title,
                        other.paths.join(", "),
                        other.note.as_deref().map(|n| format!(" ({n})")).unwrap_or_default()
                    ));
                }
                text(out)
            }
            board::RELEASE => {
                let paths = board::strings(&args, "paths");
                let gone = board::release(&self.shared, &project, Some(&self.id), None, &paths);
                text(if paths.is_empty() {
                    format!("Released {gone} claim(s).")
                } else {
                    format!("Released {}.", paths.join(", "))
                })
            }
            _ => Err("Unknown tool.".into()),
        }
    }

    /// `visual_baseline` and `visual_compare` on the app this session has open.
    async fn visual(&self, call: &ToolCall, args: &Value) -> Result<ToolResult, String> {
        let eyes = &self.shared.eyes;
        if !eyes.is_open().await {
            return Err("No app is open: call app_open first.".into());
        }
        if eyes.owner().as_deref() != Some(self.id.as_str()) {
            return Err(
                "Another session has the app open: call app_open to open it in this one.".into(),
            );
        }
        let info = self.info();
        let settings = gate::settings(&self.shared.store, &info.project_path);
        let in_repo = settings.baselines_in_repo;
        if in_repo && call.name == visual::BASELINE && info.permission_mode == PermissionMode::Plan
        {
            return Err("The session is in plan mode (read only): baselines in the repository are not written.".into());
        }
        let store = visual::Store::of(&self.shared.data_dir, &info.project_path, in_repo);
        let (here, _) = eyes.where_now().await?;
        let origin = eyes
            .home()
            .or_else(|| crate::browser::origin(&here))
            .ok_or("The open app has no web address to come back to.")?;
        let wanted = visual::wanted(args);
        let targets = if call.name == visual::BASELINE {
            self.baseline_targets(args, &origin, &wanted).await?
        } else {
            let all = store.baselined();
            if all.is_empty() {
                return Err(
                    "This project has no visual baseline yet: call visual_baseline first.".into(),
                );
            }
            let picked: Vec<_> = all
                .into_iter()
                .filter(|t| crate::browser::origin(&t.url).as_deref() == Some(origin.as_str()))
                .filter(|t| {
                    wanted.is_empty()
                        || wanted.iter().any(|w| {
                            *w == visual::key(t)
                                || *w == t.name
                                || visual::address(&origin, w).is_ok_and(|u| u == t.url)
                        })
                })
                .collect();
            if picked.is_empty() {
                return Err(format!(
                    "No baseline screen of {origin} matches: call visual_baseline for this app."
                ));
            }
            picked
        };
        let before = eyes.view();
        let driver = visual::WebDriver(eyes);
        let result = if call.name == visual::BASELINE {
            visual::baseline(&driver, &store, &targets).await
        } else {
            visual::compare(&driver, &store, &targets, visual::Options::default()).await
        };
        // Back to where the agent was.
        eyes.set_view(before);
        if eyes.where_now().await.map(|w| w.0).ok().as_deref() != Some(here.as_str()) {
            let _ = eyes.navigate(&here).await;
        }
        let _ = eyes.apply().await;
        result
    }

    async fn baseline_targets(
        &self,
        args: &Value,
        origin: &str,
        wanted: &[String],
    ) -> Result<Vec<henia_protocol::VisualTarget>, String> {
        let root = self.quality_root();
        let file = visual::screens_file(&root)?.unwrap_or_default();
        let parse_sizes = |list: &[String]| -> Result<Vec<(u32, u32)>, String> {
            list.iter()
                .map(|s| crate::app_eyes::parse_size(s))
                .collect()
        };
        let parse_themes = |list: &[String]| -> Result<Vec<AppTheme>, String> {
            list.iter()
                .map(|s| crate::app_eyes::parse_theme(s))
                .collect()
        };
        let arg_sizes = board::strings(args, "sizes");
        let arg_themes = board::strings(args, "themes");
        let mut sizes = parse_sizes(if arg_sizes.is_empty() {
            &file.sizes
        } else {
            &arg_sizes
        })?;
        if sizes.is_empty() {
            sizes = GATE_SIZES.to_vec();
        }
        let mut themes = parse_themes(if arg_themes.is_empty() {
            &file.themes
        } else {
            &arg_themes
        })?;
        if themes.is_empty() {
            themes = vec![AppTheme::Light, AppTheme::Dark];
        }
        let locale = args["locale"]
            .as_str()
            .map(str::to_string)
            .or(file.locale.clone());
        let specs: Vec<visual::ScreenSpec> = if !wanted.is_empty() {
            wanted
                .iter()
                .map(|w| visual::ScreenSpec {
                    route: Some(w.clone()),
                    ..Default::default()
                })
                .collect()
        } else if !file.screens.is_empty() {
            file.screens.clone()
        } else {
            let mut routes = visual::discover_routes(&root);
            // Links on the page the app shows now.
            if let Ok(found) = self
                .shared
                .eyes
                .script("[...document.querySelectorAll('a[href]')].map((a) => a.href)")
                .await
            {
                for href in found
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                {
                    if crate::browser::origin(href).as_deref() == Some(origin) {
                        let route = href[origin.len()..].split('#').next().unwrap_or("/");
                        let route = if route.is_empty() { "/" } else { route };
                        if !routes.iter().any(|r| r == route) && routes.len() < 6 {
                            routes.push(route.to_string());
                        }
                    }
                }
            }
            routes
                .into_iter()
                .map(|r| visual::ScreenSpec {
                    route: Some(r),
                    ..Default::default()
                })
                .collect()
        };
        visual::targets(origin, &specs, &sizes, &themes, locale.as_deref())
    }

    // ---------------------------------------------------------------------------------
    // The board while editing

    /// The warning for an edit of a file another working session claimed, once per file
    /// and turn.
    pub(super) fn board_note(&self, path: &str) -> Option<String> {
        let root = self.quality_root();
        let rel = relative(&root, path)?;
        let project = self.info().project_path;
        let claims = board::conflicts(&project, &self.id, &rel);
        let mut turns = lock(&TURNS);
        let turn = turns.entry(self.id.clone()).or_default();
        turn.edited.insert(rel.clone());
        let fresh: Vec<_> = claims
            .into_iter()
            .filter(|c| turn.warned.insert(format!("{}|{rel}", c.id)))
            .collect();
        board::warning(&rel, &fresh)
    }

    /// A file the agent changed, for the gate.
    pub(super) fn note_edit(&self, path: &str) {
        if let Some(rel) = relative(&self.quality_root(), path) {
            lock(&TURNS)
                .entry(self.id.clone())
                .or_default()
                .edited
                .insert(rel);
        }
    }

    // ---------------------------------------------------------------------------------
    // The done gate

    /// A turn begins: what the repository looks like now.
    pub(super) fn gate_start(&self) {
        let root = self.quality_root();
        let snapshot = gate::snapshot(&root);
        lock(&TURNS).insert(
            self.id.clone(),
            Turn {
                snapshot,
                ..Default::default()
            },
        );
    }

    /// The turn ended, however: the session's claims go.
    pub(super) fn quality_turn_ended(&self) {
        board::session_stopped(&self.shared, &self.id);
    }

    pub(super) fn quality_failure(&self) -> Option<String> {
        lock(&TURNS)
            .get(&self.id)
            .and_then(|turn| turn.failure.clone())
    }

    /// The files this turn changed.
    fn turn_changes(&self) -> Vec<String> {
        let root = self.quality_root();
        let (snapshot, edited) = {
            let turns = lock(&TURNS);
            match turns.get(&self.id) {
                Some(t) => (t.snapshot.clone(), t.edited.clone()),
                None => (None, HashSet::new()),
            }
        };
        let mut out: Vec<String> = match snapshot {
            Some(snapshot) => gate::changed_since(&root, &snapshot),
            None => Vec::new(),
        };
        for e in edited {
            if !out.contains(&e) {
                out.push(e);
            }
        }
        out.sort();
        out
    }

    /// Runs the checks of the done gate. `Some` is what the agent gets to go on with.
    pub(crate) async fn done_gate(&self, cancel: &CancellationToken) -> Option<String> {
        let info = self.info();
        let settings = gate::settings(&self.shared.store, &info.project_path);
        if !settings.gate || info.permission_mode == PermissionMode::Plan {
            return None;
        }
        let changed = self.turn_changes();
        if changed.is_empty() {
            return None;
        }
        let attempt = {
            let mut turns = lock(&TURNS);
            let turn = turns.entry(self.id.clone()).or_default();
            turn.attempts += 1;
            turn.attempts
        };
        let root = self.quality_root();
        let mut checks: Vec<GateCheck> = Vec::new();
        let mut feedback: Vec<String> = Vec::new();

        if settings.commands {
            for planned in gate::plan(&self.shared.store, &root, Some(&changed)) {
                if cancel.is_cancelled() {
                    return None;
                }
                // Commands of the trusted verify file were allowed with the file; any other
                // runs the way the agent's own shell call would: allowed, or asked.
                if planned.command.source != henia_protocol::VerifySource::File
                    && !self
                        .command_allowed(
                            &planned.command.command,
                            "Run a check before the agent finishes",
                            false,
                            cancel,
                        )
                        .await
                {
                    if cancel.is_cancelled() {
                        return None;
                    }
                    self.evidence_refused(&planned.command.command, &planned.cwd);
                    checks.push(GateCheck {
                        kind: GateCheckKind::Command,
                        name: planned.command.command,
                        ok: true,
                        summary: "not_allowed".into(),
                        output: None,
                        duration_ms: 0,
                        result: None,
                    });
                    continue;
                }
                let started = Instant::now();
                let hook = henia_protocol::Hook {
                    event: HookEvent::TurnEnd,
                    command: planned.command.command.clone(),
                    timeout_secs: planned.timeout_secs.unwrap_or(settings.timeout_secs),
                    matcher: None,
                    enabled: true,
                };
                let ctx = hooks::Context {
                    env: vec![("CI".into(), "1".into())],
                    ..Default::default()
                };
                let watch = self.evidence_watch(
                    &planned.command.command,
                    &planned.cwd,
                    henia_protocol::EvidenceSource::Gate,
                    cfg!(windows),
                );
                let outcome = hooks::run(
                    &hook,
                    HookEvent::TurnEnd,
                    &planned.cwd,
                    &ctx,
                    &self.sandbox(),
                    cancel,
                )
                .await;
                if cancel.is_cancelled() {
                    return None;
                }
                if let Some(watch) = watch {
                    let ended = match outcome.exit_code {
                        _ if outcome.timed_out => Ended::TimedOut,
                        Some(code) => Ended::Code(code),
                        None => Ended::Unknown,
                    };
                    self.evidence_ran(watch, ended);
                }
                let output = self.scrub_text(&outcome.output);
                let (summary, why) = if outcome.ok {
                    (String::new(), String::new())
                } else if outcome.timed_out {
                    (
                        format!("timeout:{}", hook.timeout_secs),
                        format!("timed out after {} s", hook.timeout_secs),
                    )
                } else {
                    match outcome.exit_code {
                        Some(code) => (format!("exit:{code}"), format!("exit code {code}")),
                        None => ("stopped".into(), "did not finish".into()),
                    }
                };
                if !outcome.ok {
                    let place = if planned.command.cwd.is_empty() {
                        String::new()
                    } else {
                        format!(" (in {})", planned.command.cwd)
                    };
                    feedback.push(format!(
                        "`{}`{place} failed, {why}:\n{}",
                        planned.command.command,
                        gate::failure_excerpt(&output, 80)
                    ));
                }
                checks.push(GateCheck {
                    kind: GateCheckKind::Command,
                    name: planned.command.command,
                    ok: outcome.ok,
                    summary,
                    output: (!outcome.ok).then_some(output),
                    duration_ms: started.elapsed().as_millis() as u64,
                    result: None,
                });
            }
        }

        let ui_changed = changed.iter().any(|f| gate::is_ui(f));
        let eyes = &self.shared.eyes;
        let owns_app = eyes.is_open().await && eyes.owner().as_deref() == Some(self.id.as_str());
        if ui_changed && owns_app && settings.ui && !cancel.is_cancelled() {
            let started = Instant::now();
            let folder = self.shared.data_dir.join("app").join(&self.id);
            let _ = std::fs::create_dir_all(&folder);
            // A page reloaded by its dev server shows the change.
            let checked = eyes
                .check(
                    &GATE_SIZES,
                    &[AppTheme::Light, AppTheme::Dark],
                    None,
                    &folder,
                )
                .await;
            let url = eyes.where_now().await.map(|w| w.0).unwrap_or_default();
            match checked {
                Ok((shots, findings)) => {
                    let errors: Vec<_> = findings
                        .iter()
                        .filter(|f| f.severity == UiSeverity::Error)
                        .collect();
                    let ok = errors.is_empty();
                    let result = ToolResult::UiCheck {
                        url,
                        shots,
                        findings: findings.clone(),
                        target: eyes.target().await,
                    };
                    if !ok {
                        feedback.push(format!(
                            "The layout check found {} error(s):\n{}",
                            errors.len(),
                            crate::app_eyes::model_text(&result)
                        ));
                    }
                    checks.push(GateCheck {
                        kind: GateCheckKind::UiCheck,
                        name: "ui_check".into(),
                        ok,
                        summary: if ok {
                            String::new()
                        } else {
                            format!("errors:{}", errors.len())
                        },
                        output: None,
                        duration_ms: started.elapsed().as_millis() as u64,
                        result: Some(result),
                    });
                }
                Err(error) => checks.push(GateCheck {
                    kind: GateCheckKind::UiCheck,
                    name: "ui_check".into(),
                    ok: true,
                    summary: "failed".into(),
                    output: Some(error),
                    duration_ms: started.elapsed().as_millis() as u64,
                    result: None,
                }),
            }
        }

        if ui_changed && owns_app && settings.visual && !cancel.is_cancelled() {
            let store = visual::Store::of(
                &self.shared.data_dir,
                &info.project_path,
                settings.baselines_in_repo,
            );
            let here = eyes.where_now().await.map(|w| w.0).unwrap_or_default();
            let origin = eyes.home().or_else(|| crate::browser::origin(&here));
            let targets: Vec<_> = store
                .baselined()
                .into_iter()
                .filter(|t| origin.is_some() && crate::browser::origin(&t.url) == origin)
                .take(12)
                .collect();
            if !targets.is_empty() {
                let started = Instant::now();
                let before = eyes.view();
                let compared = visual::compare(
                    &visual::WebDriver(eyes),
                    &store,
                    &targets,
                    visual::Options::default(),
                )
                .await;
                eyes.set_view(before);
                if eyes.where_now().await.map(|w| w.0).ok().as_deref() != Some(here.as_str()) {
                    let _ = eyes.navigate(&here).await;
                }
                let _ = eyes.apply().await;
                if let Ok(result) = compared {
                    let changed_screens = match &result {
                        ToolResult::Visual { screens, .. } => screens
                            .iter()
                            .filter(|s| s.state == VisualState::Changed)
                            .count(),
                        _ => 0,
                    };
                    // A visual change may be the point of the turn: shown, never red.
                    checks.push(GateCheck {
                        kind: GateCheckKind::Visual,
                        name: "visual_compare".into(),
                        ok: true,
                        summary: if changed_screens == 0 {
                            String::new()
                        } else {
                            format!("changed:{changed_screens}")
                        },
                        output: None,
                        duration_ms: started.elapsed().as_millis() as u64,
                        result: Some(result),
                    });
                }
            }
        }

        // Files another working session claimed, told once.
        let project = info.project_path.clone();
        let mut claimed = Vec::new();
        {
            let mut turns = lock(&TURNS);
            let turn = turns.entry(self.id.clone()).or_default();
            for file in &changed {
                for c in board::conflicts(&project, &self.id, file) {
                    if turn.warned.insert(format!("{}|{file}", c.id)) {
                        claimed.push((file.clone(), c));
                    }
                }
            }
        }
        if !claimed.is_empty() {
            let lines: Vec<String> = claimed
                .iter()
                .map(|(file, c)| format!("{file}: claimed by \"{}\"", c.session_title))
                .collect();
            feedback.push(format!(
                "Files you changed are claimed on the board by sessions working now. Check with board_read and coordinate with board_post before you finish:\n{}",
                lines.join("\n")
            ));
            checks.push(GateCheck {
                kind: GateCheckKind::Board,
                name: "board".into(),
                ok: false,
                summary: claimed
                    .iter()
                    .map(|(file, _)| file.as_str())
                    .collect::<Vec<_>>()
                    .join(", "),
                output: None,
                duration_ms: 0,
                result: None,
            });
        }

        if checks.is_empty() {
            return None;
        }
        let passed = checks.iter().all(|c| c.ok);
        let max_attempts = settings.max_attempts.max(1);
        let gave_up = !passed && attempt >= max_attempts;
        lock(&TURNS).entry(self.id.clone()).or_default().failure = gave_up.then(|| {
            format!(
                "Checks failed after {attempt} attempts:\n{}",
                feedback.join("\n\n").chars().take(6000).collect::<String>()
            )
        });
        self.emit(Event::GateRan {
            gate: GateRun {
                id: new_id(),
                attempt,
                max_attempts,
                checks,
                passed,
                gave_up,
                changed: changed.iter().take(gate::MAX_LISTED).cloned().collect(),
            },
        });
        if passed || gave_up {
            return None;
        }
        // The requests that follow are the gate's: another round of work it asked for.
        lock(&self.data).service_purpose = Some(GATE_PURPOSE);
        Some(format!(
            "[Henia: checks before finishing failed (attempt {attempt} of {max_attempts}). Fix the cause, then finish.]\n\n{}",
            feedback.join("\n\n")
        ))
    }

    /// Whether a command Henia runs by itself may run: the session's mode and rules allow it, or
    /// the user says so now. "Always" keeps a rule for the command (any crate or package).
    pub(super) async fn command_allowed(
        &self,
        command: &str,
        title: &str,
        // A command stored earlier, perhaps by another session, that the user has not
        // seen: full access does not cover it, only a question or a rule of the user's.
        stored: bool,
        cancel: &CancellationToken,
    ) -> bool {
        use crate::permissions::{self, Verdict};
        let info = self.info();
        let rules = self
            .shared
            .store
            .rules(&info.project_path)
            .unwrap_or_default();
        let mode = match info.permission_mode {
            PermissionMode::FullAccess if stored => PermissionMode::Ask,
            mode => mode,
        };
        match permissions::check(
            mode,
            crate::tools::ToolKind::Command,
            true,
            Some(command),
            &rules,
        ) {
            Verdict::Allow => return true,
            Verdict::Deny(_) => return false,
            Verdict::Ask(_) => {}
        }
        if cancel.is_cancelled() {
            return false;
        }
        let request = henia_protocol::PermissionRequest {
            request_id: new_id(),
            call_id: new_id(),
            tool: "shell".into(),
            kind: henia_protocol::PermissionKind::Command,
            command: Some(command.to_string()),
            path: None,
            paths: Vec::new(),
            paths_incomplete: false,
            can_always: true,
            title: Some(title.into()),
            scope: None,
            secret: None,
            removal: None,
        };
        match self.ask_user(request).await {
            Some(henia_protocol::PermissionDecision::AllowOnce) => true,
            Some(henia_protocol::PermissionDecision::AllowAlways { prefix }) => {
                // The rule the user saw in the question, else the runner of the command.
                // For a stored command only the command itself, never its program.
                let rule = if stored {
                    command.to_string()
                } else {
                    prefix
                        .filter(|p| !p.trim().is_empty())
                        .unwrap_or_else(|| gate::rule_for(command))
                };
                let _ = self.shared.store.add_rule(&info.project_path, &rule);
                true
            }
            _ => false,
        }
    }

    fn scrub_text(&self, text: &str) -> String {
        self.shared.vault.scrubber().scrub(text).into_owned()
    }
}
