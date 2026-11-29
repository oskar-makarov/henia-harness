//! What other agent programs keep that can be brought into Henia: skills, MCP servers and
//! instruction files, and bringing over what the user picks.
//!
//! Listing reads only configuration files, never credential files, and returns secret
//! names, never values. Applying an import reads secret values only when the user opts in,
//! and puts them only into Henia's secret store. OAuth sign-ins of other programs are never
//! copied: such a server comes over with its address and the user signs in once in Henia.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use henia_protocol::{
    ImportChoice, ImportOutcome, ImportResult, InventoryEntry, InventoryItem, InventoryKind,
    McpSecret, McpServerInput, McpStatus, McpTransport,
};
use serde_json::Value;

use crate::app::Shared;
use crate::{mcp, skills};

/// Where other programs keep their settings: the home folder and the per-user application
/// data folder (`%APPDATA%`, `~/Library/Application Support` or `~/.config`).
pub struct Roots {
    pub home: PathBuf,
    pub app_data: PathBuf,
}

impl Roots {
    /// The user's folders; `HENIA_IMPORT_HOME` stands in for both (tests).
    pub fn system() -> Option<Self> {
        if let Some(fake) = std::env::var_os("HENIA_IMPORT_HOME") {
            let home = PathBuf::from(fake);
            return Some(Self {
                app_data: home.join("AppData"),
                home,
            });
        }
        let home = dirs::home_dir()?;
        let app_data = if cfg!(target_os = "macos") {
            home.join("Library").join("Application Support")
        } else {
            dirs::config_dir().unwrap_or_else(|| home.join(".config"))
        };
        Some(Self { home, app_data })
    }
}

/// An MCP server as another program describes it. Secret values are read but never listed.
pub struct FoundServer {
    pub name: String,
    pub transport: McpTransport,
    pub secrets: Vec<(String, Option<String>)>,
}

/// MCP configuration files of the programs Henia knows, as `(source, path)`.
fn mcp_files(roots: &Roots, project: Option<&Path>) -> Vec<(&'static str, PathBuf)> {
    let home = &roots.home;
    let mut files = vec![
        ("claude", home.join(".claude.json")),
        (
            "claude-desktop",
            roots
                .app_data
                .join("Claude")
                .join("claude_desktop_config.json"),
        ),
        ("codex", home.join(".codex").join("config.toml")),
        ("cursor", home.join(".cursor").join("mcp.json")),
        (
            "windsurf",
            home.join(".codeium")
                .join("windsurf")
                .join("mcp_config.json"),
        ),
        ("gemini", home.join(".gemini").join("settings.json")),
    ];
    if let Some(project) = project {
        files.push(("project", project.join(".mcp.json")));
        files.push(("project", project.join(".cursor").join("mcp.json")));
    }
    files
}

/// Said once for the whole list: what an import cannot bring.
pub const CLOUD_CONNECTORS: &str = "Cloud connectors of a harness account are not stored on this computer: connect them in Henia again by the server's address.";

pub fn scan(roots: &Roots, project: Option<&Path>) -> Vec<InventoryItem> {
    let home = &roots.home;
    let mut items = Vec::new();
    for (source, dir) in [
        ("claude", home.join(".claude").join("skills")),
        ("codex", home.join(".codex").join("skills")),
        ("agents", home.join(".agents").join("skills")),
    ] {
        skills_item(&mut items, source, &dir);
    }
    for (source, file) in [
        ("claude", home.join(".claude").join("CLAUDE.md")),
        ("codex", home.join(".codex").join("AGENTS.md")),
        ("gemini", home.join(".gemini").join("GEMINI.md")),
    ] {
        instructions_item(&mut items, source, &file);
    }
    for (source, file) in mcp_files(roots, project) {
        let entries: Vec<InventoryEntry> = servers_in(source, &file)
            .into_iter()
            .map(|server| InventoryEntry {
                detail: detail(&server.transport),
                secret_names: server.secrets.iter().map(|(name, _)| name.clone()).collect(),
                note: match (&server.transport, server.secrets.is_empty()) {
                    (McpTransport::Stdio { .. }, _) => None,
                    (_, true) => Some(
                        "If this server uses a sign-in, sign in once in Henia: sign-ins of other programs are not copied."
                            .into(),
                    ),
                    (_, false) => None,
                },
                name: server.name,
            })
            .collect();
        push(
            &mut items,
            source,
            InventoryKind::McpServers,
            &file,
            entries,
        );
    }
    if let Some(project) = project {
        for name in ["AGENTS.md", "CLAUDE.md", "GEMINI.md"] {
            instructions_item(&mut items, "project", &project.join(name));
        }
        skills_item(
            &mut items,
            "project",
            &project.join(".claude").join("skills"),
        );
    }
    items
}

fn push(
    items: &mut Vec<InventoryItem>,
    source: &str,
    kind: InventoryKind,
    path: &Path,
    entries: Vec<InventoryEntry>,
) {
    if !entries.is_empty() {
        items.push(InventoryItem {
            source: source.into(),
            kind,
            path: path.display().to_string(),
            entries,
        });
    }
}

/// Folders with a `SKILL.md`, named by folder, described by the front matter.
fn skills_item(items: &mut Vec<InventoryItem>, source: &str, dir: &Path) {
    let Ok(read) = fs::read_dir(dir) else { return };
    let mut entries: Vec<InventoryEntry> = read
        .flatten()
        .filter_map(|entry| {
            if !plain_dir(&entry.path()) || !plain_file(&entry.path().join("SKILL.md")) {
                return None;
            }
            let text = fs::read_to_string(entry.path().join("SKILL.md")).ok()?;
            let description = skills::front_matter(&text)
                .1
                .map(|d| d.chars().take(200).collect());
            Some(InventoryEntry {
                name: entry.file_name().to_string_lossy().into_owned(),
                note: None,
                detail: description,
                secret_names: Vec::new(),
            })
        })
        .collect();
    entries.sort_by(|a, b| a.name.cmp(&b.name));
    push(items, source, InventoryKind::Skills, dir, entries);
}

fn instructions_item(items: &mut Vec<InventoryItem>, source: &str, file: &Path) {
    let Ok(meta) = fs::metadata(file) else { return };
    if !meta.is_file() {
        return;
    }
    let entry = InventoryEntry {
        name: file
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default(),
        note: None,
        detail: Some(format!("{} bytes", meta.len())),
        secret_names: Vec::new(),
    };
    push(
        items,
        source,
        InventoryKind::Instructions,
        file,
        vec![entry],
    );
}

/// The servers of one configuration file.
pub fn servers_in(source: &str, file: &Path) -> Vec<FoundServer> {
    let Ok(text) = fs::read_to_string(file) else {
        return Vec::new();
    };
    if file.extension().is_some_and(|e| e == "toml") {
        return toml_servers(&text);
    }
    let Ok(config) = serde_json::from_str::<Value>(&text) else {
        return Vec::new();
    };
    let mut servers: Vec<FoundServer> = config["mcpServers"]
        .as_object()
        .map(|map| {
            map.iter()
                .filter_map(|(name, v)| json_server(source, name, v))
                .collect()
        })
        .unwrap_or_default();
    // Claude Code also keeps servers per project.
    if source == "claude" {
        if let Some(projects) = config["projects"].as_object() {
            for (path, project) in projects {
                let label = Path::new(path)
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default();
                if let Some(map) = project["mcpServers"].as_object() {
                    servers.extend(map.iter().filter_map(|(name, v)| {
                        json_server(source, &format!("{name} [{label}]"), v)
                    }));
                }
            }
        }
    }
    servers
}

fn strings(value: &Value) -> Vec<String> {
    value
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

fn pairs(value: &Value) -> Vec<(String, Option<String>)> {
    value
        .as_object()
        .map(|map| {
            map.iter()
                .map(|(k, v)| (k.clone(), v.as_str().map(str::to_string)))
                .collect()
        })
        .unwrap_or_default()
}

/// The common `mcpServers` entry: `command`/`args`/`env`, or an address with `headers`.
/// Gemini CLI uses `url` for SSE and `httpUrl` for Streamable HTTP; Windsurf `serverUrl`.
fn json_server(source: &str, name: &str, server: &Value) -> Option<FoundServer> {
    if let Some(command) = server["command"].as_str() {
        return Some(FoundServer {
            name: name.into(),
            transport: McpTransport::Stdio {
                command: command.into(),
                args: strings(&server["args"]),
                cwd: server["cwd"].as_str().map(str::to_string),
            },
            secrets: pairs(&server["env"]),
        });
    }
    let kind = server["type"]
        .as_str()
        .or(server["transport"].as_str())
        .unwrap_or_default();
    let transport = if let Some(url) = server["httpUrl"].as_str() {
        McpTransport::Http { url: url.into() }
    } else {
        let url = server["url"]
            .as_str()
            .or(server["serverUrl"].as_str())?
            .to_string();
        if kind == "sse" || (source == "gemini" && kind.is_empty()) {
            McpTransport::Sse { url }
        } else {
            McpTransport::Http { url }
        }
    };
    Some(FoundServer {
        name: name.into(),
        transport,
        secrets: pairs(&server["headers"]),
    })
}

/// `[mcp_servers.<name>]` of Codex. Header values Codex takes from environment variables
/// are read from this process's environment.
fn toml_servers(text: &str) -> Vec<FoundServer> {
    let Ok(config) = text.parse::<toml::Table>() else {
        return Vec::new();
    };
    let Some(servers) = config.get("mcp_servers").and_then(|s| s.as_table()) else {
        return Vec::new();
    };
    servers
        .iter()
        .filter_map(|(name, server)| {
            let text = |key: &str| server.get(key).and_then(|v| v.as_str()).map(str::to_string);
            let table = |key: &str| -> Vec<(String, Option<String>)> {
                server
                    .get(key)
                    .and_then(|v| v.as_table())
                    .map(|t| {
                        t.iter()
                            .map(|(k, v)| (k.clone(), v.as_str().map(str::to_string)))
                            .collect()
                    })
                    .unwrap_or_default()
            };
            if let Some(command) = text("command") {
                let args = server
                    .get("args")
                    .and_then(|v| v.as_array())
                    .map(|a| {
                        a.iter()
                            .filter_map(|v| v.as_str().map(str::to_string))
                            .collect()
                    })
                    .unwrap_or_default();
                return Some(FoundServer {
                    name: name.clone(),
                    transport: McpTransport::Stdio {
                        command,
                        args,
                        cwd: text("cwd"),
                    },
                    secrets: table("env"),
                });
            }
            let url = text("url")?;
            let mut secrets = table("http_headers");
            for (header, variable) in table("env_http_headers") {
                secrets.push((header, variable.and_then(|v| std::env::var(v).ok())));
            }
            if let Some(variable) = text("bearer_token_env_var") {
                secrets.push((
                    "Authorization".into(),
                    std::env::var(variable)
                        .ok()
                        .map(|token| format!("Bearer {token}")),
                ));
            }
            Some(FoundServer {
                name: name.clone(),
                transport: McpTransport::Http { url },
                secrets,
            })
        })
        .collect()
}

/// The program's file name, or the host of an address. Never arguments, paths or queries.
fn detail(transport: &McpTransport) -> Option<String> {
    match transport {
        McpTransport::Stdio { command, .. } => Some(
            command
                .rsplit(['/', '\\'])
                .next()
                .unwrap_or(command)
                .to_string(),
        ),
        McpTransport::Http { url } | McpTransport::Sse { url } => {
            let rest = url.split_once("://").map_or(url.as_str(), |(_, rest)| rest);
            let host = rest.split(['/', '?', '#']).next().unwrap_or_default();
            Some(host.rsplit('@').next().unwrap_or(host).to_string())
        }
    }
}

fn plain_dir(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|m| m.is_dir())
}

fn plain_file(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|m| m.is_file())
}

/// Copies a folder without following links, so a link cannot pull in a file from elsewhere.
fn copy_dir(from: &Path, to: &Path) -> std::io::Result<()> {
    fs::create_dir_all(to)?;
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        let target = to.join(entry.file_name());
        let kind = entry.file_type()?;
        if kind.is_dir() {
            copy_dir(&entry.path(), &target)?;
        } else if kind.is_file() {
            fs::copy(entry.path(), target)?;
        }
    }
    Ok(())
}

/// Whether the choice is one of the entries a scan finds now. Only those are imported, so a
/// client cannot point the import at any other file.
fn listed(roots: &Roots, choice: &ImportChoice) -> bool {
    let path = Path::new(&choice.path);
    let projects: Vec<Option<&Path>> = if choice.source == "project" {
        path.ancestors().skip(1).take(2).map(Some).collect()
    } else {
        vec![None]
    };
    projects.into_iter().any(|project| {
        scan(roots, project).iter().any(|item| {
            item.source == choice.source
                && item.kind == choice.kind
                && item.path == choice.path
                && item.entries.iter().any(|e| e.name == choice.name)
        })
    })
}

/// Brings over the chosen entries and says, for each, what happened.
pub(crate) async fn apply(
    shared: &Arc<Shared>,
    choices: Vec<ImportChoice>,
    with_secrets: bool,
) -> Vec<ImportResult> {
    let roots = Roots::system();
    let mut results = Vec::new();
    for choice in choices {
        let applied = match &roots {
            Some(roots) if listed(roots, &choice) => apply_one(shared, &choice, with_secrets).await,
            Some(_) => Err("This is not among what Henia found to import.".into()),
            None => Err("Cannot find the home folder.".into()),
        };
        let (outcome, detail) = match applied {
            Ok((outcome, detail)) => (outcome, detail),
            Err(error) => (ImportOutcome::Failed, Some(error)),
        };
        results.push(ImportResult {
            choice,
            outcome,
            detail,
        });
    }
    results
}

async fn apply_one(
    shared: &Arc<Shared>,
    choice: &ImportChoice,
    with_secrets: bool,
) -> Result<(ImportOutcome, Option<String>), String> {
    let path = Path::new(&choice.path);
    match choice.kind {
        InventoryKind::McpServers => {
            let found = servers_in(&choice.source, path)
                .into_iter()
                .find(|s| s.name == choice.name)
                .ok_or("The server is no longer in that configuration.")?;
            if mcp::configs(&shared.store)
                .iter()
                .any(|c| c.name == found.name)
            {
                return Ok((
                    ImportOutcome::Skipped,
                    Some("Henia already has a server with this name.".into()),
                ));
            }
            let missing: Vec<String> = found
                .secrets
                .iter()
                .filter(|(_, value)| !with_secrets || value.is_none())
                .map(|(name, _)| name.clone())
                .collect();
            // A project's file may come from someone else's repository: its programs do not
            // run until the user has looked at the command and turned the server on.
            let enabled = !(choice.source == "project"
                && matches!(found.transport, McpTransport::Stdio { .. }));
            let input = McpServerInput {
                id: None,
                name: found.name.clone(),
                enabled,
                transport: found.transport,
                secrets: found
                    .secrets
                    .into_iter()
                    .map(|(name, value)| McpSecret {
                        name,
                        value: if with_secrets { value } else { None },
                    })
                    .collect(),
            };
            let config = mcp::save(&shared.store, &shared.secrets, input)?;
            mcp::set_imported(&shared.store, &config.id, &choice.source)?;
            if !enabled {
                return Ok((
                    ImportOutcome::Imported,
                    Some("Turned off: it comes from the project. Check its command, then turn it on.".into()),
                ));
            }
            shared
                .mcp
                .connect(&config, &shared.store, &shared.secrets, &shared.pool)
                .await;
            let status = shared.mcp.info(&config, &shared.secrets);
            let detail = match status.status {
                McpStatus::NeedsLogin => Some(
                    "Sign in once in Henia: sign-ins of other programs are not copied.".to_string(),
                ),
                McpStatus::Failed if !missing.is_empty() => Some(format!(
                    "Enter the values of {} in Henia; then reconnect. ({})",
                    missing.join(", "),
                    status.error.unwrap_or_default()
                )),
                McpStatus::Failed => status.error,
                _ if !missing.is_empty() => Some(format!(
                    "Enter the values of {} in Henia.",
                    missing.join(", ")
                )),
                _ => None,
            };
            Ok((ImportOutcome::Imported, detail))
        }
        InventoryKind::Skills => {
            let from = path.join(&choice.name);
            if !from.join("SKILL.md").is_file() {
                return Err("The skill is no longer there.".into());
            }
            let to = skills::henia_dir(&shared.data_dir).join(&choice.name);
            if to.exists() {
                return Ok((
                    ImportOutcome::Skipped,
                    Some("Henia already has a skill in a folder with this name.".into()),
                ));
            }
            copy_dir(&from, &to).map_err(|e| format!("Cannot copy the skill: {e}"))?;
            let text = fs::read_to_string(to.join("SKILL.md")).unwrap_or_default();
            let name = skills::front_matter(&text)
                .0
                .unwrap_or_else(|| choice.name.clone());
            skills::mark_imported(&shared.store, &name, &choice.source)?;
            Ok((ImportOutcome::Imported, None))
        }
        InventoryKind::Instructions => {
            if choice.source == "project" {
                return Ok((
                    ImportOutcome::Skipped,
                    Some(
                        "Henia already reads the project's rule files by itself: AGENTS.md, CLAUDE.md, GEMINI.md, Cursor, Copilot, Windsurf, Cline, Roo, Aider and Junie."
                            .into(),
                    ),
                ));
            }
            let text =
                fs::read_to_string(path).map_err(|e| format!("Cannot read the file: {e}"))?;
            let heading = format!(
                "# Instructions imported from {} ({})",
                choice.source, choice.name
            );
            let base = shared.base_prompt()?;
            if base.contains(&heading) {
                return Ok((
                    ImportOutcome::Skipped,
                    Some("These instructions are already in the base prompt.".into()),
                ));
            }
            // Added to the base prompt, where the user sees and edits them.
            let combined = format!("{base}\n\n{heading}\n\n{}", text.trim());
            shared
                .store
                .set_setting(crate::app::BASE_PROMPT, Some(&combined))?;
            Ok((
                ImportOutcome::Imported,
                Some("Added to the base prompt.".into()),
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECRETS: [&str; 5] = [
        "sk-live-1234",
        "ghp_token_5678",
        "hunter2",
        "--api-key=abc999",
        "user:pa55",
    ];

    #[test]
    fn lists_every_program_without_secret_values() {
        let home = tempfile::tempdir().unwrap();
        let app_data = tempfile::tempdir().unwrap();
        let home_path = home.path();
        let roots = Roots {
            home: home_path.to_path_buf(),
            app_data: app_data.path().to_path_buf(),
        };
        fs::create_dir_all(home_path.join(".claude/skills/pdf")).unwrap();
        fs::write(
            home_path.join(".claude/skills/pdf/SKILL.md"),
            "---\nname: pdf\ndescription: \"Work with PDFs\"\n---\n",
        )
        .unwrap();
        fs::write(home_path.join(".claude/CLAUDE.md"), "Be brief.").unwrap();
        fs::write(
            home_path.join(".claude/.credentials.json"),
            r#"{"token":"sk-live-1234"}"#,
        )
        .unwrap();
        fs::write(
            home_path.join(".claude.json"),
            r#"{"oauthAccount":{"emailAddress":"me@example.com"},"mcpServers":{
                "github":{"command":"C:\\tools\\gh-mcp.exe","args":["--api-key=abc999"],"env":{"GITHUB_TOKEN":"ghp_token_5678"}},
                "remote":{"type":"http","url":"https://user:pa55@mcp.example.com/path?q=1","headers":{"Authorization":"Bearer hunter2"}}},
              "projects":{"C:/work/app":{"mcpServers":{"db":{"command":"db-mcp"}}}}}"#,
        )
        .unwrap();
        fs::create_dir_all(app_data.path().join("Claude")).unwrap();
        fs::write(app_data.path().join("Claude/claude_desktop_config.json"), r#"{"mcpServers":{"files":{"command":"npx","args":["-y","@modelcontextprotocol/server-filesystem","C:/x"]}}}"#).unwrap();
        fs::create_dir_all(home_path.join(".cursor")).unwrap();
        fs::write(
            home_path.join(".cursor/mcp.json"),
            r#"{"mcpServers":{"linear":{"url":"https://mcp.linear.app/mcp"}}}"#,
        )
        .unwrap();
        fs::create_dir_all(home_path.join(".codeium/windsurf")).unwrap();
        fs::write(home_path.join(".codeium/windsurf/mcp_config.json"), r#"{"mcpServers":{"search":{"serverUrl":"https://search.example.com/mcp","headers":{"X-Key":"sk-live-1234"}}}}"#).unwrap();
        fs::create_dir_all(home_path.join(".gemini")).unwrap();
        fs::write(home_path.join(".gemini/settings.json"), r#"{"mcpServers":{"old":{"url":"https://old.example.com/sse"},"new":{"httpUrl":"https://new.example.com/mcp"}}}"#).unwrap();
        fs::create_dir_all(home_path.join(".codex")).unwrap();
        fs::write(
            home_path.join(".codex/auth.json"),
            r#"{"OPENAI_API_KEY":"sk-live-1234"}"#,
        )
        .unwrap();
        fs::write(
            home_path.join(".codex/config.toml"),
            "[mcp_servers.docs]\ncommand = \"npx\"\nargs = [\"-y\", \"docs\", \"--token\", \"hunter2\"]\nenv = { DOCS_KEY = \"sk-live-1234\" }\n[mcp_servers.web]\nurl = \"https://web.example.com/mcp\"\nbearer_token_env_var = \"HENIA_TEST_UNSET_VAR\"\n",
        )
        .unwrap();

        let items = scan(&roots, None);
        let json = serde_json::to_string(&items).unwrap();
        for secret in SECRETS {
            assert!(!json.contains(secret), "{secret} leaked: {json}");
        }
        assert!(!json.contains("me@example.com"));
        let servers = |source: &str| -> Vec<(String, Option<String>, Vec<String>)> {
            items
                .iter()
                .filter(|i| i.source == source && i.kind == InventoryKind::McpServers)
                .flat_map(|i| {
                    i.entries
                        .iter()
                        .map(|e| (e.name.clone(), e.detail.clone(), e.secret_names.clone()))
                })
                .collect()
        };
        assert_eq!(
            servers("claude"),
            [
                (
                    "github".into(),
                    Some("gh-mcp.exe".into()),
                    vec!["GITHUB_TOKEN".to_string()]
                ),
                (
                    "remote".into(),
                    Some("mcp.example.com".into()),
                    vec!["Authorization".to_string()]
                ),
                ("db [app]".into(), Some("db-mcp".into()), vec![]),
            ]
        );
        assert_eq!(servers("claude-desktop")[0].0, "files");
        assert_eq!(servers("cursor")[0].1.as_deref(), Some("mcp.linear.app"));
        assert_eq!(servers("windsurf")[0].2, ["X-Key"]);
        assert_eq!(servers("gemini").len(), 2);
        assert_eq!(
            servers("codex"),
            [
                (
                    "docs".into(),
                    Some("npx".into()),
                    vec!["DOCS_KEY".to_string()]
                ),
                (
                    "web".into(),
                    Some("web.example.com".into()),
                    vec!["Authorization".to_string()]
                ),
            ]
        );
        let linear = items
            .iter()
            .flat_map(|i| &i.entries)
            .find(|e| e.name == "linear")
            .unwrap();
        assert!(linear
            .note
            .as_deref()
            .unwrap()
            .contains("sign in once in Henia"));

        // Transports as each program means them.
        let gemini = servers_in("gemini", &home_path.join(".gemini/settings.json"));
        assert!(matches!(
            gemini.iter().find(|s| s.name == "old").unwrap().transport,
            McpTransport::Sse { .. }
        ));
        assert!(matches!(
            gemini.iter().find(|s| s.name == "new").unwrap().transport,
            McpTransport::Http { .. }
        ));
        let claude = servers_in("claude", &home_path.join(".claude.json"));
        assert_eq!(
            claude[0].secrets,
            [(
                "GITHUB_TOKEN".to_string(),
                Some("ghp_token_5678".to_string())
            )]
        );
    }
}
