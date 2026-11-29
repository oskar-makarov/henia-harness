//! The system message. It is made of visible blocks and nothing else: what
//! `join` returns is sent to the model byte for byte.

use std::fs;
use std::path::Path;

use henia_protocol::{PermissionMode, PromptBlock, SystemPromptView};
use sha2::{Digest, Sha256};

/// The built-in base prompt. The user can replace it, see `SetBasePrompt`.
pub const DEFAULT_BASE_PROMPT: &str = "\
You are Henia, a coding agent working in the user's project on their computer. \
You act through the tools provided with this request.

- Work in small steps. Use the tools to look at the project instead of guessing.
- Read a file before you change it. Use edit_file for changes to existing files and write_file for new files.
- Use shell to run builds, tests and other commands. It starts in the project folder.
- For work with several steps keep a short plan with update_plan and keep its statuses current.
- If a tool returns an error, read it, fix the call and try again.
- Before finishing, stop and reap temporary test processes and servers you started for this task. Preserve user-requested services and report any intentionally left running.
- At the end of your turn say briefly what you changed and what you did not verify.
- Reply in the language the user writes in.";

pub(crate) const PROCESS_CLEANUP_REMINDER: &str = "Before finishing a task, stop and reap temporary test processes and servers you started for that task, including their child processes. Preserve user-requested services, active work and processes you did not start. Report anything intentionally left running.";

/// The base prompt and the environment. The session puts the project's blocks (rules, card,
/// knowledge, style) between them, see `agent::rules_side`.
pub fn build(base: &str, project: &Path, mode: PermissionMode) -> Vec<PromptBlock> {
    let mut blocks = vec![PromptBlock {
        id: "base".into(),
        title: "Base prompt".into(),
        source: None,
        text: base.to_string(),
    }];
    if let Some((path, text)) = workspace_rules() {
        blocks.push(PromptBlock {
            id: "workspace".into(),
            title: "Workspace rules".into(),
            source: Some(path),
            text,
        });
    }
    blocks.push(PromptBlock {
        id: "environment".into(),
        title: "Environment".into(),
        source: None,
        text: environment(project, mode),
    });
    blocks
}

pub(crate) fn workspace_rules() -> Option<(String, String)> {
    let path = std::env::var("HENIA_WORKSPACE_RULES_FILE").ok()?;
    if fs::metadata(&path).ok()?.len() > 16384 {
        return None;
    }
    let text = fs::read_to_string(&path).ok()?;
    (!text.trim().is_empty()).then_some((path, text))
}

/// Keeps the prompt cache warm: the environment block (date, git branch) is taken once
/// per session and reused, so the system message stays byte for byte the same between
/// turns. It is taken again only when the permission mode changes, which the user does.
pub fn keep_environment(
    blocks: &mut [PromptBlock],
    frozen: &mut Option<(PermissionMode, String)>,
    mode: PermissionMode,
) {
    let Some(block) = blocks.iter_mut().find(|b| b.id == "environment") else {
        return;
    };
    match frozen {
        Some((kept, text)) if *kept == mode => block.text = text.clone(),
        _ => *frozen = Some((mode, block.text.clone())),
    }
}

pub fn join(blocks: &[PromptBlock]) -> String {
    let texts: Vec<&str> = blocks.iter().map(|b| b.text.as_str()).collect();
    texts.join("\n\n")
}

pub fn view(blocks: Vec<PromptBlock>, last_sent_sha256: Option<String>) -> SystemPromptView {
    let text = join(&blocks);
    SystemPromptView {
        blocks,
        token_estimate: estimate_tokens(&text),
        sha256: sha256_hex(&text),
        last_sent_sha256,
        text,
    }
}

pub fn sha256_hex(text: &str) -> String {
    Sha256::digest(text.as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// Rough size in tokens: four characters per token.
pub fn estimate_tokens(text: &str) -> u32 {
    text.chars().count().div_ceil(4).min(u32::MAX as usize) as u32
}

fn environment(project: &Path, mode: PermissionMode) -> String {
    let shell = if cfg!(windows) { "PowerShell" } else { "sh" };
    let mut lines = vec![
        "# Environment".to_string(),
        String::new(),
        format!("- Working directory: {}", project.display()),
        format!(
            "- Platform: {} ({})",
            std::env::consts::OS,
            std::env::consts::ARCH
        ),
        format!("- Shell: {shell}"),
        format!("- Date: {}", chrono::Local::now().format("%Y-%m-%d")),
    ];
    if let Some(branch) = git_branch(project) {
        lines.push(format!("- Git branch: {branch}"));
    }
    let mode = match mode {
        PermissionMode::Ask => "ask (the user confirms edits and commands)",
        PermissionMode::AcceptEdits => {
            "accept_edits (edits apply without asking, commands need confirmation)"
        }
        PermissionMode::Plan => "plan (read only, edits and commands are refused)",
        PermissionMode::FullAccess => "full_access (no confirmations)",
        PermissionMode::Auto => {
            "auto (safe actions run, risky ones and anything outside the project need confirmation)"
        }
    };
    lines.push(format!("- Permission mode: {mode}"));
    lines.push(PROCESS_CLEANUP_REMINDER.into());
    lines.join("\n")
}

fn git_branch(project: &Path) -> Option<String> {
    let head = fs::read_to_string(project.join(".git").join("HEAD")).ok()?;
    head.trim()
        .strip_prefix("ref: refs/heads/")
        .map(str::to_string)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blocks_join_into_the_text() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join(".git")).unwrap();
        fs::write(
            dir.path().join(".git/HEAD"),
            "ref: refs/heads/feature/x
",
        )
        .unwrap();

        let blocks = build("BASE", dir.path(), PermissionMode::Plan);
        assert_eq!(blocks.len(), 2);
        assert!(blocks[1].text.contains("- Git branch: feature/x"));
        assert!(blocks[1].text.contains("- Permission mode: plan"));

        let view = view(blocks.clone(), None);
        assert_eq!(
            view.text,
            format!(
                "BASE

{}",
                blocks[1].text
            )
        );
        assert_eq!(view.sha256, sha256_hex(&view.text));
        assert_eq!(view.sha256.len(), 64);
    }

    #[test]
    fn default_prompt_has_no_long_dashes() {
        assert!(!DEFAULT_BASE_PROMPT.contains(['\u{2014}', '\u{2013}']));
    }

    #[test]
    fn custom_base_prompts_keep_the_process_cleanup_reminder() {
        let blocks = build("Custom instructions", Path::new("."), PermissionMode::Ask);
        assert!(join(&blocks).contains(PROCESS_CLEANUP_REMINDER));
    }
}
