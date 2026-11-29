//! Tools the model can call, and the registry that holds them.
//!
//! Anything implementing [`Tool`] can be registered, which is how tools from other
//! sources (MCP servers) are meant to join later.

use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use futures_util::future::BoxFuture;
use henia_protocol::{Event, PlanItem, ToolResult};
use henia_provider::ToolDef;
use serde::de::DeserializeOwned;
use serde::Deserialize;
use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;

mod fs;
pub(crate) mod shell;

pub(crate) use shell::{kill_tree, shell_command};

/// What a tool does to the outside world. Decides how permissions treat it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolKind {
    /// Reads files. The `path` argument is checked against the project root.
    Read,
    /// Changes files. The `path` argument is checked against the project root.
    Edit,
    /// Runs the `command` argument.
    Command,
    /// Touches only the session itself.
    Internal,
}

pub struct ToolCtx {
    /// The project folder.
    pub root: PathBuf,
    pub call_id: String,
    /// Set when the user stops the turn. Long running tools must watch it.
    pub cancel: CancellationToken,
    pub emit: Arc<dyn Fn(Event) + Send + Sync>,
    /// Environment variables for a command: the secrets it asked for.
    pub env: Vec<(String, String)>,
    /// Puts placeholders in place of secret values in what the tool returns.
    pub scrub: Arc<crate::vault::Scrubber>,
    pub session_id: String,
}

/// `Err` is a message for the model, written so that it can correct the call.
pub type ToolFuture<'a> = BoxFuture<'a, Result<ToolResult, String>>;

pub trait Tool: Send + Sync {
    fn name(&self) -> &str;
    fn description(&self) -> &str;
    /// JSON schema of the arguments.
    fn parameters(&self) -> Value;
    fn kind(&self) -> ToolKind;
    fn call<'a>(&'a self, ctx: &'a ToolCtx, args: Value) -> ToolFuture<'a>;
}

#[derive(Default)]
pub struct Registry {
    tools: Vec<Box<dyn Tool>>,
}

impl Registry {
    pub fn builtin() -> Self {
        let mut registry = Self::default();
        for tool in fs::tools() {
            registry.register(Box::new(tool));
        }
        registry.register(Box::new(shell::Shell));
        registry.register(Box::new(UpdatePlan));
        registry.register(Box::new(ProposeDecision));
        registry
    }

    pub fn register(&mut self, tool: Box<dyn Tool>) {
        self.tools.push(tool);
    }

    pub fn get(&self, name: &str) -> Option<&dyn Tool> {
        self.tools
            .iter()
            .find(|t| t.name() == name)
            .map(|t| t.as_ref())
    }

    pub fn names(&self) -> Vec<&str> {
        self.tools.iter().map(|t| t.name()).collect()
    }

    /// Definitions for the `tools` field of a chat request.
    pub fn defs(&self) -> Vec<ToolDef> {
        self.tools
            .iter()
            .map(|t| ToolDef {
                name: t.name().to_string(),
                description: t.description().to_string(),
                parameters: t.parameters(),
            })
            .collect()
    }
}

/// Resolves a path given by the model against the project root, without touching the disk.
/// The flag tells whether the result is inside the root.
pub fn resolve(root: &Path, path: &str) -> (PathBuf, bool) {
    let mut resolved = PathBuf::new();
    for component in root.join(path).components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                resolved.pop();
            }
            other => resolved.push(other),
        }
    }
    let inside = resolved.starts_with(root)
        && match (real_path(&resolved), real_path(root)) {
            (Some(real), Some(real_root)) => real.starts_with(real_root),
            _ => false,
        };
    (resolved, inside)
}

/// Like [`resolve`], with more folders that count as inside: a session's extra roots.
pub fn resolve_within(root: &Path, extra: &[PathBuf], path: &str) -> (PathBuf, bool) {
    let (resolved, inside) = resolve(root, path);
    if inside {
        return (resolved, true);
    }
    let text = resolved.to_string_lossy();
    let inside = extra.iter().any(|folder| resolve(folder, &text).1);
    (resolved, inside)
}

/// The path with symlinks followed: the nearest entry that exists (a dangling link counts)
/// is canonicalized and the rest appended, so a link inside the project that points
/// outside is seen as outside. `None` when that entry cannot be resolved.
fn real_path(path: &Path) -> Option<PathBuf> {
    let mut existing = path;
    let mut rest = Vec::new();
    while existing.symlink_metadata().is_err() {
        rest.push(existing.file_name()?);
        existing = existing.parent()?;
    }
    let mut real = existing.canonicalize().ok()?;
    real.extend(rest.iter().rev());
    Some(real)
}

/// Edits under a `.git` folder can make git run code (hooks, config), so they always ask.
/// Any `.git` component counts, also in the forms Windows treats as the same name.
pub fn is_sensitive(root: &Path, resolved: &Path) -> bool {
    let relative = real_path(resolved)
        .zip(real_path(root))
        .and_then(|(real, real_root)| real.strip_prefix(real_root).ok().map(Path::to_path_buf));
    let paths = [
        resolved.strip_prefix(root).ok().map(Path::to_path_buf),
        relative,
    ];
    paths.iter().flatten().any(|path| {
        path.components().any(|component| {
            let name = component.as_os_str().to_string_lossy().to_ascii_lowercase();
            // Alternate data streams, trailing dots and spaces, 8.3 short names.
            let name = name.split(':').next().unwrap_or_default();
            name.trim_end_matches(['.', ' ']) == ".git" || name.starts_with("git~")
        })
    })
}

fn parse<T: DeserializeOwned>(args: Value) -> Result<T, String> {
    serde_json::from_value(args).map_err(|e| format!("Invalid arguments: {e}"))
}

/// Puts a decision in front of the user, who adds it to the project card with one click.
struct ProposeDecision;

pub const PROPOSE_DECISION: &str = "propose_decision";

impl Tool for ProposeDecision {
    fn name(&self) -> &str {
        PROPOSE_DECISION
    }

    fn description(&self) -> &str {
        "Propose a lasting decision about the project (a choice of library, a rule of the          codebase, an agreed way of working) for its project card. The user sees it and adds it          with one click. One short sentence; only for decisions that should hold in later sessions."
    }

    fn parameters(&self) -> Value {
        json!({
            "type": "object",
            "properties": { "text": { "type": "string", "description": "The decision, one sentence" } },
            "required": ["text"]
        })
    }

    fn kind(&self) -> ToolKind {
        ToolKind::Internal
    }

    fn call<'a>(&'a self, _ctx: &'a ToolCtx, args: Value) -> ToolFuture<'a> {
        Box::pin(async move {
            let text = args["text"].as_str().unwrap_or_default().trim().to_string();
            if text.is_empty() {
                return Err("text is empty: give the decision in one sentence.".into());
            }
            Ok(ToolResult::Text {
                text: "Shown to the user, who decides whether it goes into the project card. Do not repeat it.".into(),
            })
        })
    }
}

struct UpdatePlan;

impl Tool for UpdatePlan {
    fn name(&self) -> &str {
        "update_plan"
    }

    fn description(&self) -> &str {
        "Replace the task plan shown to the user. Send the whole list every time, \
         with at most one item in_progress."
    }

    fn parameters(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "items": {
                    "type": "array",
                    "items": {
                        "type": "object",
                        "properties": {
                            "content": { "type": "string", "description": "Short description of the task" },
                            "status": { "type": "string", "enum": ["pending", "in_progress", "completed"] }
                        },
                        "required": ["content", "status"]
                    }
                }
            },
            "required": ["items"]
        })
    }

    fn kind(&self) -> ToolKind {
        ToolKind::Internal
    }

    fn call<'a>(&'a self, ctx: &'a ToolCtx, args: Value) -> ToolFuture<'a> {
        #[derive(Deserialize)]
        struct Args {
            items: Vec<PlanItem>,
        }
        Box::pin(async move {
            let args: Args = parse(args)?;
            (ctx.emit)(Event::PlanUpdated { plan: args.items });
            Ok(ToolResult::Text {
                text: "Plan updated.".into(),
            })
        })
    }
}

/// How much of a text file the file widget shows.
const PREVIEW_CHARS: usize = 2000;

/// Whether a file's name says it holds secrets: `.env` files, keys, credentials.
pub fn is_secret_name(path: &str) -> bool {
    let name = path
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(path)
        .to_lowercase();
    name.starts_with(".env")
        || name.starts_with("id_rsa")
        || name.starts_with("id_ed25519")
        || name.starts_with("id_ecdsa")
        || name.starts_with("id_dsa")
        || [
            ".npmrc",
            ".netrc",
            ".pgpass",
            ".pypirc",
            "credentials",
            "credentials.json",
            "secrets.json",
            "secrets.yaml",
            "secrets.yml",
        ]
        .contains(&name.as_str())
        || [
            ".pem",
            ".key",
            ".p12",
            ".pfx",
            ".keystore",
            ".jks",
            ".kdbx",
            ".ppk",
        ]
        .iter()
        .any(|ext| name.ends_with(ext))
}

/// The type of a file by its extension.
pub fn mime(path: &str) -> &'static str {
    let ext = path.rsplit('.').next().unwrap_or_default().to_lowercase();
    match ext.as_str() {
        "rs" => "text/x-rust",
        "md" | "markdown" => "text/markdown",
        "json" => "application/json",
        "toml" => "application/toml",
        "yaml" | "yml" => "application/yaml",
        "js" | "mjs" | "cjs" => "text/javascript",
        "ts" | "tsx" => "text/typescript",
        "jsx" => "text/javascript",
        "py" => "text/x-python",
        "html" | "htm" => "text/html",
        "css" => "text/css",
        "xml" => "application/xml",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "pdf" => "application/pdf",
        "sh" => "text/x-shellscript",
        "csv" => "text/csv",
        _ => "text/plain",
    }
}

/// The file widget's view of a file. `content` is the file's text (`None` if binary or
/// unknown), `text` what the model reads, `diff` a change.
pub fn file_view(
    path: &str,
    action: henia_protocol::FileAction,
    size: u64,
    content: Option<&str>,
    diff: Option<String>,
    text: String,
) -> ToolResult {
    let secret = is_secret_name(path);
    let preview = content
        .filter(|_| !secret)
        .map(|c| match c.char_indices().nth(PREVIEW_CHARS) {
            Some((cut, _)) => c[..cut].to_string(),
            None => c.to_string(),
        });
    ToolResult::File {
        path: path.to_string(),
        action,
        size,
        mime: mime(path).to_string(),
        preview,
        secret,
        diff: diff.filter(|_| !secret),
        text,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extra_roots_count_as_inside() {
        let project = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        let file = other.path().join("a.txt");
        let text = file.to_string_lossy().to_string();
        assert!(!resolve_within(project.path(), &[], &text).1);
        assert!(resolve_within(project.path(), &[other.path().to_path_buf()], &text).1);
        assert!(resolve_within(project.path(), &[other.path().to_path_buf()], "x.txt").1);
    }

    #[test]
    fn resolve_keeps_track_of_the_root() {
        let root = std::env::temp_dir().join("henia-root");
        assert_eq!(
            resolve(&root, "src/main.rs"),
            (root.join("src").join("main.rs"), true)
        );
        assert_eq!(resolve(&root, "./a/../b.txt"), (root.join("b.txt"), true));
        assert_eq!(resolve(&root, "."), (root.clone(), true));
        assert!(!resolve(&root, "../other/file").1);
        assert!(!resolve(&root, "a/../../henia-root-2/x").1);
        let outside = std::env::temp_dir().join("elsewhere.txt");
        assert_eq!(resolve(&root, &outside.to_string_lossy()), (outside, false));
    }

    #[test]
    fn symlinks_out_of_the_project_count_as_outside() {
        let root = tempfile::tempdir().unwrap();
        let elsewhere = tempfile::tempdir().unwrap();
        std::fs::create_dir(root.path().join("real")).unwrap();
        assert!(resolve(root.path(), "real/new/file.txt").1);
        #[cfg(unix)]
        let linked = std::os::unix::fs::symlink(elsewhere.path(), root.path().join("link"));
        #[cfg(windows)]
        let linked = std::os::windows::fs::symlink_dir(elsewhere.path(), root.path().join("link"));
        // Creating links on Windows needs developer mode or admin rights.
        if linked.is_ok() {
            assert!(!resolve(root.path(), "link/file.txt").1);
            assert!(!resolve(root.path(), "link/new/file.txt").1);
            // A link to something that does not exist yet is outside too.
            let target = elsewhere.path().join("missing.txt");
            #[cfg(unix)]
            std::os::unix::fs::symlink(&target, root.path().join("dangling")).unwrap();
            #[cfg(windows)]
            std::os::windows::fs::symlink_file(&target, root.path().join("dangling")).unwrap();
            assert!(!resolve(root.path(), "dangling").1);
        }
    }

    #[test]
    fn tricky_paths_stay_outside() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path();
        std::fs::create_dir(root.join("src")).unwrap();
        assert!(resolve(root, "src/../src/./new.txt").1);
        assert!(resolve(root, "src\\..\\new.txt").1);
        for path in [
            "..",
            "../",
            "src/../../x",
            "src/../../../../../../x",
            "./../x",
            "a/b/../../../x",
        ] {
            assert!(!resolve(root, path).1, "{path:?} is outside");
        }
        // A sibling folder whose name starts with the project name is still outside.
        let sibling = format!("{}-other", root.display());
        assert!(!resolve(root, &sibling).1);
        assert!(!resolve(root, &format!("{sibling}/file.txt")).1);
        let absolute_inside = root.join("src").join("x.txt");
        assert!(resolve(root, &absolute_inside.to_string_lossy()).1);
    }

    #[cfg(windows)]
    #[test]
    fn windows_path_forms_do_not_escape() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path();
        for path in [
            "src\\..\\..\\x",
            "src/..\\../x",
            "\\Windows\\System32\\drivers\\etc\\hosts",
            "/Windows/System32",
            "C:x.txt",
            "D:\\x.txt",
            "\\\\?\\C:\\Windows\\x",
            "\\\\server\\share\\x",
            "\\\\.\\PhysicalDrive0",
        ] {
            assert!(!resolve(root, path).1, "{path:?} is outside");
        }
        // Climbing out from a differently cased spelling of the project is still outside.
        let upper = root.to_string_lossy().to_uppercase() + "\\..\\..\\x";
        assert!(!resolve(root, &upper).1);
    }

    #[test]
    fn git_folder_is_sensitive() {
        let root = std::env::temp_dir().join("henia-root");
        assert!(is_sensitive(
            &root,
            &root.join(".git").join("hooks").join("pre-commit")
        ));
        assert!(!is_sensitive(&root, &root.join(".github").join("ci.yml")));
        assert!(is_sensitive(
            &root,
            &root.join("sub").join(".git").join("config")
        ));
        assert!(is_sensitive(&root, &root.join(".GIT. ").join("config")));
        assert!(is_sensitive(&root, &root.join("GIT~1").join("config")));
        assert!(is_sensitive(
            &root,
            &root.join(".git::$INDEX_ALLOCATION").join("config")
        ));
    }

    #[test]
    fn builtin_tools_are_registered() {
        let registry = Registry::builtin();
        assert_eq!(
            registry.names(),
            [
                "read_file",
                "write_file",
                "edit_file",
                "list_dir",
                "glob",
                "grep",
                "shell",
                "update_plan",
                "propose_decision"
            ]
        );
        for def in registry.defs() {
            assert_eq!(def.parameters["type"], "object", "{}", def.name);
            assert!(!def.description.is_empty());
        }
    }
}
