//! The session's side of the evidence (`crate::evidence`): what is seen while a turn runs.
//! Checks come from the done gate, from commands Henia ran for its own engine and for
//! external agents, and from the tool log of an agent that runs commands itself. Screens
//! come from the finished tool calls. All of it is put together when the turn ends.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};

use henia_protocol::{
    EngineKind, Event, EvidenceCheck, EvidenceEngine, EvidenceGap, EvidenceGapKind, EvidenceKind,
    EvidenceResult, EvidenceShot, EvidenceSource, GateCheckKind, GateRun, MessageOrigin, Role,
    TaskEvidence, ToolResult, TurnEnd, UiSeverity,
};
use serde_json::Value;

use super::{lock, new_id, Session};
use crate::evidence::{self, Before, Start, Tree, Wanted};
use crate::evidence_command as command;
use crate::tools::{Tool, ToolKind};
use crate::{gate, now_ms};

/// Screenshots kept, the latest.
const MAX_SHOTS: usize = 8;

/// The turn in progress, by session.
#[derive(Default)]
struct Turn {
    root: PathBuf,
    /// `None` when Henia did not see the turn begin.
    start: Option<Start>,
    message_id: Option<String>,
    request: String,
    /// What Henia itself sent the agent back with: not the user's request.
    feedback: Option<String>,
    /// A tool ran: only then can files have changed.
    acted: bool,
    /// Files changed with tools, as they were before.
    edited: BTreeMap<String, Before>,
    /// When tools changed files, to tell what changed while a check ran.
    edits: Vec<(u64, String)>,
    checks: Vec<(EvidenceCheck, Tree)>,
    gaps: Vec<EvidenceGap>,
    shots: Vec<(EvidenceShot, Tree)>,
    engines: Vec<EvidenceEngine>,
}

static TURNS: LazyLock<Mutex<HashMap<String, Turn>>> = LazyLock::new(Default::default);

/// A check about to run, with the files as it finds them.
pub(crate) struct Watch {
    line: String,
    cwd: PathBuf,
    root: PathBuf,
    kind: EvidenceKind,
    clear: bool,
    source: EvidenceSource,
    started: u64,
    before: Tree,
}

/// How a check ended.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Ended {
    Code(i32),
    TimedOut,
    /// No exit code reached Henia.
    Unknown,
    Background,
}

fn relative(root: &Path, path: &str) -> Option<String> {
    let (full, _) = crate::tools::resolve(root, path);
    let rel = full
        .strip_prefix(root)
        .ok()?
        .to_string_lossy()
        .replace('\\', "/");
    (!rel.is_empty()).then_some(rel)
}

/// The exit code an agent's own tool log gives as a field of its output.
pub(crate) fn reported_code(raw_output: &Value) -> Option<i32> {
    [raw_output, &raw_output["metadata"]]
        .iter()
        .flat_map(|v| ["exit_code", "exitCode"].map(|key| &v[key]))
        .find_map(Value::as_i64)
        .and_then(|code| i32::try_from(code).ok())
}

impl Session {
    /// This session and the ones above it that work in the same folder: a subagent's
    /// check is evidence for the turn that sent it.
    fn evidence_sessions(&self) -> Vec<String> {
        let info = self.info();
        let mut out = vec![self.id.clone()];
        // A reviewer proves nothing for the turn it reviews or the one after it.
        let mut parent = info
            .parent_id
            .filter(|_| info.agent_type.as_deref() != Some(crate::review::REVIEW_TYPE));
        while let Some(id) = parent {
            let Ok(session) = self.shared.session(&id) else {
                break;
            };
            let above = session.info();
            if above.project_path != info.project_path || out.contains(&id) {
                break;
            }
            out.push(id);
            parent = above.parent_id;
        }
        out
    }

    fn evidence_engine(&self) -> EvidenceEngine {
        let info = self.info();
        match info.engine.kind {
            EngineKind::Agent => {
                let option = info
                    .engine
                    .options
                    .iter()
                    .find(|o| o.category.as_deref() == Some("model"));
                let model = option
                    .and_then(|o| o.values.iter().find(|v| v.value == o.current))
                    .map(|v| v.name.clone())
                    .or(info.model);
                EvidenceEngine {
                    key: info
                        .engine
                        .agent_id
                        .as_ref()
                        .map(|id| format!("agent:{id}")),
                    name: info
                        .engine
                        .agent_name
                        .or(info.engine.agent_id)
                        .unwrap_or_default(),
                    model,
                }
            }
            EngineKind::Henia => {
                let key = info
                    .provider_id
                    .as_ref()
                    .zip(info.model.as_ref())
                    .map(|(provider, model)| format!("henia:{provider}:{model}"));
                let id = info.provider_id.unwrap_or_default();
                let name = self
                    .shared
                    .store
                    .providers()
                    .unwrap_or_default()
                    .into_iter()
                    .find(|p| p.id == id)
                    .map_or(id, |p| p.name);
                EvidenceEngine {
                    key,
                    name,
                    model: info.model,
                }
            }
        }
    }

    /// The full text of a message of the conversation.
    pub(crate) fn message_text(&self, id: &str) -> Option<String> {
        lock(&self.data)
            .messages
            .iter()
            .find(|m| m.id == id)
            .map(|m| m.text.clone())
    }

    /// A turn begins. Reads the state of the project: runs on a blocking thread.
    pub(super) fn evidence_start(&self) {
        let root = PathBuf::from(self.info().project_path);
        let start = evidence::start(&root);
        // The message that started the turn is already in the conversation.
        let first = lock(&self.data)
            .messages
            .last()
            .filter(|m| m.role == Role::User)
            .map(|m| (m.id.clone(), m.text.clone(), m.origin.clone()));
        let mut turn = Turn {
            root,
            start: Some(start),
            engines: vec![self.evidence_engine()],
            ..Default::default()
        };
        if let Some((id, text, origin)) = first {
            turn.ask(id, text, origin.as_ref());
        }
        lock(&TURNS).insert(self.id.clone(), turn);
    }

    /// A turn goes on that Henia did not see begin.
    pub(super) fn evidence_resumed(&self, resumed: bool) {
        if resumed {
            let turn = Turn {
                root: PathBuf::from(self.info().project_path),
                engines: vec![self.evidence_engine()],
                ..Default::default()
            };
            lock(&TURNS).insert(self.id.clone(), turn);
        }
    }

    /// Looks at an event on its way to the clients.
    pub(super) fn evidence_see(&self, event: &Event) {
        match event {
            Event::InputDelivered { message, .. } => {
                if let Some(turn) = lock(&TURNS).get_mut(&self.id) {
                    turn.ask(
                        message.id.clone(),
                        message.text.clone(),
                        message.origin.as_ref(),
                    );
                }
            }
            Event::ToolCallStarted { .. } => {
                if let Some(turn) = lock(&TURNS).get_mut(&self.id) {
                    turn.acted = true;
                }
            }
            Event::EngineHandoff { .. } => {
                let engine = self.evidence_engine();
                if let Some(turn) = lock(&TURNS).get_mut(&self.id) {
                    turn.note_engine(engine);
                }
            }
            Event::ToolCallFinished {
                result,
                is_error: false,
                ..
            } => self.evidence_shots(result),
            Event::GateRan { gate } => self.evidence_gate(gate),
            _ => {}
        }
    }

    /// Text Henia sends the agent back with, so that it is not taken for the request.
    pub(super) fn evidence_feedback(&self, text: &str) {
        if let Some(turn) = lock(&TURNS).get_mut(&self.id) {
            turn.feedback = Some(text.to_string());
        }
    }

    /// The app as a tool saw it. Pages of the web are not: they show no change.
    fn evidence_shots(&self, result: &ToolResult) {
        let shots: Vec<EvidenceShot> = match result {
            ToolResult::AppView {
                frame_path: Some(path),
                width,
                height,
                theme,
                ..
            } => vec![EvidenceShot {
                path: path.clone(),
                width: *width,
                height: *height,
                theme: Some(*theme),
                stale: false,
            }],
            ToolResult::UiCheck { shots, .. } => shots
                .iter()
                .filter_map(|s| {
                    Some(EvidenceShot {
                        path: s.frame_path.clone()?,
                        width: s.width,
                        height: s.height,
                        theme: Some(s.theme),
                        stale: false,
                    })
                })
                .collect(),
            _ => return,
        };
        if shots.is_empty() {
            return;
        }
        let Some(tree) = self.evidence_tree() else {
            return;
        };
        for id in self.evidence_sessions() {
            if let Some(turn) = lock(&TURNS).get_mut(&id) {
                turn.acted = true;
                for shot in &shots {
                    turn.shots.retain(|(s, _)| s.path != shot.path);
                    turn.shots.push((shot.clone(), tree.clone()));
                }
                let extra = turn.shots.len().saturating_sub(MAX_SHOTS);
                turn.shots.drain(..extra);
            }
        }
    }

    /// The gate's checks of the screen. Its commands are noted as each one runs.
    fn evidence_gate(&self, gate: &GateRun) {
        for check in &gate.checks {
            let (kind, result, count) = match (check.kind, &check.result) {
                (GateCheckKind::UiCheck, Some(shown @ ToolResult::UiCheck { findings, .. })) => {
                    self.evidence_shots(shown);
                    let errors = findings
                        .iter()
                        .filter(|f| f.severity == UiSeverity::Error)
                        .count();
                    let result = if check.ok {
                        EvidenceResult::Passed
                    } else {
                        EvidenceResult::Failed
                    };
                    (EvidenceKind::Layout, result, errors)
                }
                (GateCheckKind::UiCheck, _) => {
                    self.evidence_gap(EvidenceGapKind::LayoutFailed, None);
                    continue;
                }
                (GateCheckKind::Visual, _) => {
                    let changed = check
                        .summary
                        .strip_prefix("changed:")
                        .and_then(|n| n.parse().ok())
                        .unwrap_or(0);
                    let result = if changed == 0 {
                        EvidenceResult::Passed
                    } else {
                        EvidenceResult::Changed
                    };
                    (EvidenceKind::Visual, result, changed)
                }
                _ => continue,
            };
            let Some(tree) = self.evidence_tree() else {
                return;
            };
            self.evidence_add(
                EvidenceCheck {
                    kind,
                    name: String::new(),
                    cwd: String::new(),
                    source: EvidenceSource::Gate,
                    result,
                    exit_code: None,
                    timed_out: false,
                    count: (count > 0).then_some(count as u32),
                    at: now_ms(),
                    duration_ms: check.duration_ms,
                    stale: false,
                    runs: 1,
                },
                tree,
            );
        }
    }

    /// A tool is about to change the file. `known`: the text before, where only the agent
    /// knows it; it may be a part of the file only.
    pub(crate) fn evidence_edit(&self, path: &str, known: Option<Option<&str>>) {
        let root = PathBuf::from(self.info().project_path);
        let Some(rel) = relative(&root, path) else {
            return;
        };
        let before = match known {
            None => evidence::before(&root.join(&rel)),
            Some(None) => Before::Absent,
            Some(Some(_)) => Before::Unknown,
        };
        for id in self.evidence_sessions() {
            if let Some(turn) = lock(&TURNS).get_mut(&id) {
                turn.acted = true;
                turn.edits.push((now_ms(), rel.clone()));
                turn.edited
                    .entry(rel.clone())
                    .or_insert_with(|| before.clone());
            }
        }
    }

    /// The files as they are now, while a turn is recorded.
    fn evidence_tree(&self) -> Option<Tree> {
        let (root, edited) = {
            let turns = lock(&TURNS);
            let turn = turns.get(&self.id)?;
            (
                turn.root.clone(),
                turn.edited.keys().cloned().collect::<BTreeSet<_>>(),
            )
        };
        Some(Tree::read(&root, &edited))
    }

    /// Before a command runs: `None` unless it is a check.
    pub(crate) fn evidence_watch(
        &self,
        line: &str,
        cwd: &Path,
        source: EvidenceSource,
        powershell: bool,
    ) -> Option<Watch> {
        self.evidence_watch_since(line, cwd, source, powershell, now_ms())
    }

    /// `started`: when the command began, which may be before this look at the files.
    pub(crate) fn evidence_watch_since(
        &self,
        line: &str,
        cwd: &Path,
        source: EvidenceSource,
        powershell: bool,
        started: u64,
    ) -> Option<Watch> {
        let check = match command::classify(line, powershell) {
            Some(check) => check,
            // The project says that this command checks it.
            None if source == EvidenceSource::Gate => command::Check {
                kind: EvidenceKind::Command,
                clear: true,
            },
            None => return None,
        };
        let root = PathBuf::from(self.info().project_path);
        let mut before = self.evidence_tree()?;
        // On a busy computer this look comes late and may hold a change the check did not see.
        before.forget_later(&root, started);
        Some(Watch {
            line: line.to_string(),
            cwd: cwd.to_path_buf(),
            root,
            kind: check.kind,
            // The gate takes the exit code of the line as the owner wrote it.
            clear: check.clear || source == EvidenceSource::Gate,
            source,
            started,
            before,
        })
    }

    /// Before a call of Henia's own shell runs, with the command as it will.
    pub(super) async fn evidence_call(
        self: &Arc<Self>,
        tool: &dyn Tool,
        args: &Value,
    ) -> Option<Watch> {
        if tool.kind() != ToolKind::Command {
            return None;
        }
        let line = args["command"].as_str()?.to_string();
        command::classify(&line, cfg!(windows))?;
        let session = self.clone();
        tokio::task::spawn_blocking(move || {
            let root = PathBuf::from(session.info().project_path);
            session.evidence_watch(&line, &root, EvidenceSource::Tool, cfg!(windows))
        })
        .await
        .ok()
        .flatten()
    }

    pub(super) async fn evidence_called(self: &Arc<Self>, watch: Watch, result: &ToolResult) {
        let ended = match result {
            // Windows PowerShell has no `&&`: the line did not run at all.
            ToolResult::Command {
                output,
                exit_code: Some(1),
                ..
            } if cfg!(windows) && output.contains("InvalidEndOfLine") => return,
            ToolResult::Command {
                exit_code: Some(code),
                ..
            } => Ended::Code(*code),
            ToolResult::Command {
                timed_out: true, ..
            } => Ended::TimedOut,
            ToolResult::Command { .. } => Ended::Unknown,
            _ => Ended::Background,
        };
        let session = self.clone();
        let _ = tokio::task::spawn_blocking(move || session.evidence_ran(watch, ended)).await;
    }

    pub(crate) fn evidence_ran(&self, watch: Watch, ended: Ended) {
        self.evidence_ran_at(watch, ended, now_ms());
    }

    /// `at`: when the command ended.
    pub(crate) fn evidence_ran_at(&self, mut watch: Watch, ended: Ended, at: u64) {
        let line = self.evidence_scrub(&watch.line);
        let (name, cwd) = evidence::command_name(&line, &watch.cwd, &watch.root);
        let gap = |kind| self.evidence_gap(kind, Some(name.clone()));
        let (code, timed_out) = match ended {
            // The program was not found: nothing was checked, and nothing is said of it.
            Ended::Code(126 | 127 | 9009) => return,
            Ended::Code(_) if !watch.clear => return gap(EvidenceGapKind::ExitHidden),
            Ended::Code(code) => (Some(code), false),
            Ended::TimedOut => (None, true),
            Ended::Unknown => return gap(EvidenceGapKind::NoExitCode),
            Ended::Background => return gap(EvidenceGapKind::Background),
        };
        let Some(mut after) = self.evidence_tree() else {
            return;
        };
        after.forget_later(&watch.root, at);
        let mut edited = BTreeSet::new();
        if let Some(turn) = lock(&TURNS).get(&self.id) {
            // What a tool changed since the check began, the check did not see.
            for (at, path) in &turn.edits {
                if *at >= watch.started {
                    watch.before.forget(path);
                    after.forget(path);
                }
            }
            edited.extend(turn.edited.keys().cloned());
        }
        self.evidence_add(
            EvidenceCheck {
                kind: watch.kind,
                name,
                cwd,
                source: watch.source,
                result: if code == Some(0) {
                    EvidenceResult::Passed
                } else {
                    EvidenceResult::Failed
                },
                exit_code: code,
                timed_out,
                count: None,
                at,
                duration_ms: at.saturating_sub(watch.started),
                stale: false,
                runs: 1,
            },
            watch.before.after_check(&after, &edited),
        );
    }

    fn evidence_add(&self, check: EvidenceCheck, tree: Tree) {
        for id in self.evidence_sessions() {
            if let Some(turn) = lock(&TURNS).get_mut(&id) {
                turn.gaps
                    .retain(|g| g.name.is_none() || g.name.as_deref() != Some(&check.name));
                turn.checks.push((check.clone(), tree.clone()));
            }
        }
    }

    /// Something that should have checked the change and did not.
    pub(crate) fn evidence_gap(&self, kind: EvidenceGapKind, name: Option<String>) {
        let gap = EvidenceGap { kind, name };
        for id in self.evidence_sessions() {
            if let Some(turn) = lock(&TURNS).get_mut(&id) {
                if !turn.gaps.contains(&gap) {
                    turn.gaps.push(gap.clone());
                }
            }
        }
    }

    /// A check of the project the user did not allow.
    pub(super) fn evidence_refused(&self, line: &str, cwd: &Path) {
        let root = PathBuf::from(self.info().project_path);
        let (name, _) = evidence::command_name(&self.evidence_scrub(line), cwd, &root);
        self.evidence_gap(EvidenceGapKind::NotAllowed, Some(name));
    }

    fn evidence_scrub(&self, text: &str) -> String {
        self.shared.vault.scrubber().scrub(text).into_owned()
    }

    /// The turn ended: its evidence, kept, or `None` when it changed no files. Reads the
    /// project: runs on a blocking thread.
    pub(super) fn evidence_finish(
        &self,
        ended: TurnEnd,
        cost: Option<f64>,
    ) -> Option<Box<TaskEvidence>> {
        let mut turn = lock(&TURNS).remove(&self.id)?;
        if !turn.acted {
            return None;
        }
        turn.note_engine(self.evidence_engine());
        let root = turn.root.clone();
        let seen = turn.start.is_some();
        let start = turn.start.unwrap_or_default();
        let mut files = evidence::changes(&root, &start, &turn.edited);
        if files.is_empty() {
            return None;
        }
        let paths: Vec<String> = files.iter().map(|f| f.path.clone()).collect();
        let edited: BTreeSet<String> = turn.edited.keys().cloned().collect();
        let mut tree = Tree::read(&root, &edited);
        tree.base = evidence::base_of(&root, &start);

        let trees: Vec<&Tree> = turn
            .checks
            .iter()
            .map(|(_, t)| t)
            .chain(turn.shots.iter().map(|(_, t)| t))
            .collect();
        let moved = evidence::moved(&root, &trees);
        let (check_moved, shot_moved) = moved.split_at(turn.checks.len());
        let checks = evidence::last_runs(
            turn.checks
                .iter()
                .zip(check_moved)
                .map(|((check, _), stale)| EvidenceCheck {
                    stale: *stale,
                    ..check.clone()
                })
                .collect(),
        );
        let shots: Vec<EvidenceShot> = turn
            .shots
            .iter()
            .zip(shot_moved)
            .map(|((shot, _), stale)| EvidenceShot {
                stale: *stale,
                ..shot.clone()
            })
            .collect();

        let wanted: Vec<Wanted> = gate::plan(&self.shared.store, &root, Some(&paths))
            .into_iter()
            .map(|p| {
                let line = self.evidence_scrub(&p.command.command);
                let (command, cwd) = evidence::command_name(&line, &p.cwd, &root);
                Wanted { command, cwd }
            })
            .collect();
        let mut gaps = turn.gaps;
        let mut gap = |kind| gaps.push(EvidenceGap { kind, name: None });
        let looked = shots.iter().any(|s| !s.stale)
            || checks
                .iter()
                .any(|c| !c.stale && matches!(c.kind, EvidenceKind::Layout | EvidenceKind::Visual));
        if !looked && paths.iter().any(|p| gate::is_ui(p)) {
            gap(EvidenceGapKind::NotSeen);
        }
        if !seen {
            gap(EvidenceGapKind::Restarted);
        } else if !tree.in_git() {
            gap(EvidenceGapKind::NoGit);
        }
        if ended != TurnEnd::Finished && self.quality_failure().is_none() {
            gap(EvidenceGapKind::Unfinished);
        }
        let (gaps, outcome) = evidence::judge(&checks, &wanted, gaps);

        let files_total = files.len() as u32;
        let state = evidence::state_of(&root, tree.head.as_deref(), &files);
        let uncommitted = evidence::uncommitted(&tree, &files);
        files.truncate(evidence::MAX_FILES);
        let record = TaskEvidence {
            id: new_id(),
            session_id: self.id.clone(),
            message_id: turn.message_id,
            request: evidence::request_text(&self.evidence_scrub(&turn.request), &root),
            at: now_ms(),
            ended,
            outcome,
            files,
            files_total,
            checks,
            gaps,
            shots,
            engines: turn.engines,
            cost,
            branch: evidence::branch(&root),
            commit: tree.head.clone(),
            uncommitted,
            state,
            changed_since: Some(false),
            reviews: Vec::new(),
        };
        // As everything else that is stored: no value of a secret in any field.
        let record = self
            .shared
            .vault
            .scrubber()
            .scrub_json(&record)
            .unwrap_or(record);
        if let Err(error) = self.shared.store.save_evidence(&record, tree) {
            eprintln!("henia-core: cannot keep the evidence of a turn: {error}");
        }
        Some(Box::new(record))
    }
}

impl Turn {
    /// The first message of the user in the turn is its request.
    fn ask(&mut self, id: String, text: String, origin: Option<&MessageOrigin>) {
        let user = matches!(origin, None | Some(MessageOrigin::User));
        if !user || self.message_id.is_some() || self.feedback.as_deref() == Some(text.as_str()) {
            return;
        }
        self.message_id = Some(id);
        self.request = crate::pull_request::own_words(&text).to_string();
    }

    fn note_engine(&mut self, engine: EvidenceEngine) {
        // An agent names its model only once it runs: the same engine, now with its model.
        if self
            .engines
            .last()
            .is_some_and(|e| e.name == engine.name && e.model.is_none())
        {
            self.engines.pop();
        }
        if self.engines.last() != Some(&engine) {
            self.engines.push(engine);
        }
    }
}
