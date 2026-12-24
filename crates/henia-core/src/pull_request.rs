//! The pull request of a session's branch: what one would be made of, sending it, how it
//! stands, and giving the agent what failed.
//!
//! Everything goes through the user's own `gh` and `git`. Looking changes nothing. A commit,
//! a push and a new pull request happen only in `SendPullRequest`, with what the user saw:
//! when the project is another by then, nothing is sent. A push is never forced and never
//! goes to the branch the pull request asks to merge into.

use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;

use henia_protocol::{
    Command, Delivery, EvidenceFileStatus, PullRequest, PullRequestBlock, PullRequestChange,
    PullRequestCheck, PullRequestDraft, PullRequestFix, PullRequestSend, PullRequestState,
    PullRequestTexts, PullRequestView, ResponseData,
};
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tokio::io::AsyncWriteExt;

use crate::app::Shared;
use crate::github::{self, Call, Fault};
use crate::store::Store;
use crate::{evidence, lock, new_id, now_ms, safe_git, workspace};

#[path = "pull_request_fix.rs"]
mod fix;
#[path = "pull_request_state.rs"]
mod state;
#[path = "pull_request_watch.rs"]
pub(crate) mod watch;

pub(crate) use fix::{closed, event_message, own_words};

/// Between two looks at GitHub for one session.
const FRESH_MS: u64 = 45_000;
/// Between two looks the user asked for.
const NOW_MS: u64 = 4_000;
const MAX_PAUSE_MS: u64 = 30 * 60_000;
/// Hooks of the project run in a commit and a push.
const GIT_TIMEOUT: Duration = Duration::from_secs(600);
const MAX_CHANGES: usize = 300;
const MAX_COMMITS: usize = 50;
const MAX_TEMPLATE: u64 = 64 * 1024;
/// Logs given to the agent at once.
const MAX_LOGS: usize = 3;
const MAX_REMARK: usize = 2_000;
const MAX_HASHED: u64 = 20 * 1024 * 1024;

/// One push at a time: two clicks never make two commits.
static SENDING: LazyLock<tokio::sync::Mutex<()>> = LazyLock::new(Default::default);
/// One look at a time, so that several windows share an answer.
static LOOKING: LazyLock<tokio::sync::Mutex<()>> = LazyLock::new(Default::default);
static SEEN: LazyLock<Mutex<HashMap<String, Seen>>> = LazyLock::new(Default::default);

/// The last answer about a session.
#[derive(Clone, Default)]
struct Seen {
    branch: Option<String>,
    pull: Option<PullRequest>,
    block: Option<PullRequestBlock>,
    error: Option<String>,
    checked_at: Option<u64>,
    tried_at: u64,
    failures: u32,
}

/// Why GitHub did not answer the question.
#[derive(Debug, PartialEq)]
enum Trouble {
    Block(PullRequestBlock),
    Error(String),
}

impl Trouble {
    fn text(self) -> String {
        match self {
            Trouble::Error(text) => text,
            Trouble::Block(block) => match block {
                PullRequestBlock::NoGit => "The project is not a git repository.",
                PullRequestBlock::NoCommit => "The repository has no commit yet.",
                PullRequestBlock::NoRemote => "The project has no remote on GitHub.",
                PullRequestBlock::NoGh => "gh (the GitHub CLI) is not installed.",
                PullRequestBlock::SignedOut => "gh is not signed in: run `gh auth login`.",
                PullRequestBlock::NoAccess => {
                    "The account gh is signed in with does not see this repository."
                }
                PullRequestBlock::Offline => "GitHub cannot be reached.",
            }
            .into(),
        }
    }
}

/// The pull request a session opened.
#[derive(Clone, Serialize, Deserialize)]
struct Link {
    host: String,
    repo: String,
    number: u32,
    branch: String,
}

fn link_key(session_id: &str) -> String {
    format!("pull_request:{session_id}")
}

pub(crate) fn forget_sessions(
    store: &Store,
    ids: &std::collections::HashSet<String>,
) -> Result<(), String> {
    for id in ids {
        store.set_setting(&link_key(id), None)?;
        lock(&SEEN).remove(id);
    }
    Ok(())
}

pub(crate) async fn run(shared: &Arc<Shared>, command: Command) -> Result<ResponseData, String> {
    match command {
        Command::GetPullRequest { session_id, now } => Ok(ResponseData::PullRequest {
            view: view(shared, &session_id, now).await?,
        }),
        Command::PreparePullRequest { session_id } => Ok(ResponseData::PullRequestDraft {
            draft: prepare(shared, &session_id).await?,
        }),
        Command::SendPullRequest { session_id, send } => send_now(shared, &session_id, send).await,
        Command::FixPullRequest { session_id, what } => {
            let queue_id = give_to_agent(shared, &session_id, what).await?;
            Ok(ResponseData::MessageAccepted { queue_id })
        }
        _ => Err("Not a command about pull requests.".into()),
    }
}

async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> T + Send + 'static,
) -> Result<T, String> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|e| e.to_string())
}

// ---------------------------------------------------------------------------------------
// The project's side

#[derive(Clone, Debug, PartialEq, Eq)]
struct Remote {
    name: String,
    host: String,
    owner: String,
    repo: String,
}

impl Remote {
    fn full(&self) -> String {
        format!("{}/{}", self.owner, self.repo)
    }
}

#[derive(Clone, Debug)]
struct Local {
    /// The repository's top folder.
    root: PathBuf,
    /// The project within it, with `/`, empty for the top.
    prefix: String,
    branch: Option<String>,
    head: String,
    remote: Remote,
}

/// Where a remote's address points, when that is GitHub.
fn github_remote(name: &str, url: &str) -> Option<Remote> {
    static URL: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"^(?:(?:https?|ssh|git)://(?:[^/@]*@)?([A-Za-z0-9.-]+)(?::\d+)?/|(?:[^/@:]+@)?([A-Za-z0-9.-]+):/?)([A-Za-z0-9][A-Za-z0-9_.-]*)/([A-Za-z0-9_.][A-Za-z0-9_.-]*?)(?:\.git)?/?$",
        )
        .expect("remote pattern")
    });
    let found = URL.captures(url.trim())?;
    let host = found.get(1).or(found.get(2))?.as_str().to_lowercase();
    let host = match host.as_str() {
        "ssh.github.com" | "www.github.com" => "github.com".to_string(),
        // A name from the user's ssh settings, such as `github-work`.
        alias if !alias.contains('.') && alias.contains("github") => "github.com".to_string(),
        known if known.contains("github") || known.ends_with(".ghe.com") => host,
        _ => return None,
    };
    Some(Remote {
        name: name.into(),
        host,
        owner: found[3].into(),
        repo: found[4].into(),
    })
}

fn line(root: &Path, args: &[&str]) -> Option<String> {
    safe_git::read(root, args)
        .map(|t| t.trim().to_string())
        .filter(|t| !t.is_empty())
}

fn local(project: &Path) -> Result<Local, PullRequestBlock> {
    let root = workspace::repo_root(project).map_err(|_| PullRequestBlock::NoGit)?;
    let prefix = workspace::prefix_in(&root, project)
        .to_string_lossy()
        .replace('\\', "/");
    let head =
        line(&root, &["rev-parse", "--verify", "-q", "HEAD"]).ok_or(PullRequestBlock::NoCommit)?;
    let branch = evidence::branch(&root);
    // One run of git for all settings: this is asked again and again.
    let settings: HashMap<String, String> = safe_git::read(&root, &["config", "--list", "-z"])
        .unwrap_or_default()
        .split('\0')
        .filter_map(|entry| entry.split_once('\n'))
        .map(|(key, value)| (key.to_string(), value.trim().to_string()))
        .collect();
    let config = |key: &str| settings.get(key).cloned();
    let mut names: Vec<&str> = settings
        .keys()
        .filter_map(|k| k.strip_prefix("remote.")?.strip_suffix(".url"))
        .collect();
    names.sort_unstable();
    let remotes: Vec<Remote> = names
        .into_iter()
        .filter_map(|name| {
            [
                format!("remote.{name}.pushurl"),
                format!("remote.{name}.url"),
            ]
            .iter()
            .filter_map(|key| config(key))
            .find_map(|url| github_remote(name, &url))
            // A short form from the user's `insteadOf` settings.
            .or_else(|| {
                let url = line(&root, &["remote", "get-url", "--", name])?;
                github_remote(name, &url)
            })
        })
        .collect();
    // The remote git itself would push the branch to.
    let wanted = [
        branch
            .as_ref()
            .and_then(|b| config(&format!("branch.{b}.pushremote"))),
        config("remote.pushdefault"),
        branch
            .as_ref()
            .and_then(|b| config(&format!("branch.{b}.remote"))),
        Some("origin".into()),
    ];
    let remote = wanted
        .into_iter()
        .flatten()
        .find_map(|name| remotes.iter().find(|r| r.name == name))
        .or(remotes.first())
        .cloned()
        .ok_or(PullRequestBlock::NoRemote)?;
    Ok(Local {
        root,
        prefix,
        branch,
        head,
        remote,
    })
}

impl Local {
    /// The branch as it was last seen on GitHub.
    fn pushed(&self) -> Option<String> {
        let branch = self.branch.as_ref()?;
        let name = format!("refs/remotes/{}/{branch}", self.remote.name);
        line(&self.root, &["rev-parse", "--verify", "-q", &name]).map(|_| name)
    }

    /// The main branch, as far as the project knows without asking.
    fn on_main(&self) -> bool {
        let Some(branch) = &self.branch else {
            return true;
        };
        let head = format!("refs/remotes/{}/HEAD", self.remote.name);
        match line(&self.root, &["symbolic-ref", "--short", "-q", &head]) {
            Some(main) => main.strip_prefix(&format!("{}/", self.remote.name)) == Some(branch),
            None => matches!(branch.as_str(), "main" | "master"),
        }
    }

    fn ahead(&self) -> u32 {
        self.pushed()
            .and_then(|there| {
                line(
                    &self.root,
                    &["rev-list", "--count", &format!("{there}..HEAD")],
                )
            })
            .and_then(|n| n.parse().ok())
            .unwrap_or(0)
    }

    /// Changed and new files, relative to the repository.
    fn changes(&self) -> Vec<(String, EvidenceFileStatus)> {
        let text = safe_git::query(
            &self.root,
            &[
                "status",
                "--porcelain=v1",
                "-z",
                "--untracked-files=all",
                "--no-renames",
                "--ignore-submodules=all",
            ],
        )
        .unwrap_or_default();
        text.split('\0')
            .filter_map(|entry| {
                let (code, path) = (entry.get(..2)?, entry.get(3..)?);
                let status = if code == "??" || code.contains('A') {
                    EvidenceFileStatus::Added
                } else if code.contains('D') {
                    EvidenceFileStatus::Deleted
                } else {
                    EvidenceFileStatus::Modified
                };
                Some((path.to_string(), status))
            })
            .collect()
    }

    fn stamp(&self, path: &str) -> String {
        let full = self.root.join(path);
        let Ok(meta) = std::fs::symlink_metadata(&full) else {
            return "gone".into();
        };
        let bytes = if meta.file_type().is_symlink() {
            std::fs::read_link(&full).map(|t| t.to_string_lossy().into_owned().into_bytes())
        } else if meta.len() <= MAX_HASHED {
            std::fs::read(&full)
        } else {
            let at = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok());
            return format!("{}-{}", meta.len(), at.unwrap_or_default().as_nanos());
        };
        let hash = Sha256::digest(bytes.unwrap_or_default());
        hash.iter().take(12).map(|b| format!("{b:02x}")).collect()
    }
}

/// Files that usually hold secrets: never picked for a commit by themselves.
fn holds_secrets(path: &str) -> bool {
    static NAMES: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"(?i)(?:^|/)(?:\.env(?:\.[^/]*)?|\.npmrc|\.netrc|\.pypirc|id_(?:rsa|dsa|ecdsa|ed25519)[^/]*|credentials(?:\.[^/]*)?|secrets?\.[^/]*|[^/]*\.(?:pem|key|pfx|p12|jks|keystore|kdbx))$",
        )
        .expect("secret file pattern")
    });
    static SAMPLE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)\.(?:example|sample|template|dist)$").expect("sample pattern")
    });
    NAMES.is_match(path) && !SAMPLE.is_match(path)
}

/// The project's template for descriptions, where GitHub looks for it.
fn template(root: &Path) -> Option<String> {
    let top = root.canonicalize().ok()?;
    let named = |folder: &Path| -> Option<PathBuf> {
        let mut found: Vec<PathBuf> = std::fs::read_dir(folder)
            .ok()?
            .flatten()
            .filter(|e| {
                let name = e.file_name().to_string_lossy().to_lowercase();
                name == "pull_request_template.md" || name == "pull_request_template.txt"
            })
            .map(|e| e.path())
            .collect();
        found.sort();
        found.into_iter().next()
    };
    [root.join(".github"), root.to_path_buf(), root.join("docs")]
        .iter()
        .filter_map(|folder| named(folder))
        // A link out of the repository is not read into a public text.
        .filter_map(|path| path.canonicalize().ok().filter(|p| p.starts_with(&top)))
        .find(|p| {
            p.metadata()
                .is_ok_and(|m| m.is_file() && m.len() <= MAX_TEMPLATE)
        })
        .and_then(|p| std::fs::read_to_string(p).ok())
        .map(|t| t.replace("\r\n", "\n").trim().to_string())
        .filter(|t| !t.is_empty())
}

/// A name for a new branch, from the session's title where that has Latin letters.
fn branch_name(root: &Path, remote: &str, title: &str) -> String {
    let mut words = String::new();
    for c in title.to_lowercase().chars() {
        if c.is_ascii_alphanumeric() {
            words.push(c);
        } else if !words.is_empty() && !words.ends_with('-') {
            words.push('-');
        }
        if words.len() >= 40 {
            break;
        }
    }
    let words = words.trim_matches('-');
    let name = if words.len() < 3 {
        format!("henia/work-{}", &new_id()[..6])
    } else {
        format!("henia/{words}")
    };
    let taken = |name: &str| {
        [
            format!("refs/heads/{name}"),
            format!("refs/remotes/{remote}/{name}"),
        ]
        .iter()
        .any(|r| line(root, &["rev-parse", "--verify", "-q", r]).is_some())
    };
    let free = (2..100).map(|n| format!("{name}-{n}")).find(|n| !taken(n));
    if taken(&name) {
        free.unwrap_or(name)
    } else {
        name
    }
}

/// Git as the user runs it: their name on the commits, their sign-in and the project's
/// hooks. Only for what they pressed a button for.
async fn git(root: &Path, args: &[&str], input: Option<String>) -> Result<String, String> {
    let mut command = tokio::process::Command::new("git");
    crate::process::hide_window(&mut command);
    command
        .args(args)
        .current_dir(root)
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(if input.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let mut child = command
        .spawn()
        .map_err(|e| format!("Cannot start git: {e}"))?;
    let stdin = child.stdin.take();
    let work = async {
        let write = async {
            if let (Some(mut stdin), Some(input)) = (stdin, input) {
                let _ = stdin.write_all(input.as_bytes()).await;
            }
        };
        tokio::join!(write, child.wait_with_output()).1
    };
    let what = args
        .iter()
        .find(|a| !a.starts_with('-'))
        .copied()
        .unwrap_or("git");
    let out = tokio::time::timeout(GIT_TIMEOUT, work)
        .await
        .map_err(|_| format!("git {what} did not finish in time."))?
        .map_err(|e| e.to_string())?;
    let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).trim().to_string();
    if out.status.success() {
        return Ok(text(&out.stdout));
    }
    let said = format!("{}\n{}", text(&out.stdout), text(&out.stderr));
    Err(format!("git {what} failed: {}", tidy(&said)))
}

/// What a program said, short and without a sign-in in an address.
fn tidy(text: &str) -> String {
    static LOGIN: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"://[^/@\s]+@").expect("login pattern"));
    let text = evidence::hide_known_credentials(&LOGIN.replace_all(text.trim(), "://")).to_string();
    let from = text.char_indices().rev().nth(1500).map_or(0, |(i, _)| i);
    text[from..].trim().to_string()
}

// ---------------------------------------------------------------------------------------
// GitHub's side

fn trouble(fault: Fault) -> Trouble {
    match fault {
        Fault::Missing => Trouble::Block(PullRequestBlock::NoGh),
        Fault::TimedOut => Trouble::Block(PullRequestBlock::Offline),
        Fault::Failed(error) => Trouble::Error(tidy(&error)),
    }
}

/// Why `gh` ended with an error.
fn refusal(reply: &github::Reply) -> Trouble {
    let said = reply.err.to_lowercase();
    let has = |words: &[&str]| words.iter().any(|w| said.contains(w));
    if reply.code == 4 || has(&["gh auth login", "http 401", "bad credentials"]) {
        return Trouble::Block(PullRequestBlock::SignedOut);
    }
    if has(&[
        "error connecting to",
        "dial tcp",
        "no such host",
        "i/o timeout",
        "tls handshake",
        "connection refused",
        "network is unreachable",
    ]) {
        return Trouble::Block(PullRequestBlock::Offline);
    }
    let answer: Value = serde_json::from_str(&reply.out).unwrap_or_default();
    let errors = answer["errors"].as_array().cloned().unwrap_or_default();
    if errors.iter().any(|e| e["type"] == "NOT_FOUND") {
        return Trouble::Block(PullRequestBlock::NoAccess);
    }
    // A refused request says why in its errors, more exactly than `gh` does.
    let details: Vec<&str> = errors
        .iter()
        .filter_map(|e| e["message"].as_str().or(e.as_str()))
        .collect();
    let text = if details.is_empty() {
        reply.err.clone()
    } else {
        details.join("\n")
    };
    if text.trim().is_empty() {
        return Trouble::Error(format!("gh ended with code {}.", reply.code));
    }
    Trouble::Error(tidy(&text))
}

async fn api(
    project: &Path,
    host: &str,
    args: &[&str],
    input: Option<Value>,
    tail: Option<usize>,
) -> Result<String, Trouble> {
    let mut all = vec!["api".to_string(), "--hostname".into(), host.into()];
    all.extend(args.iter().map(|a| a.to_string()));
    if input.is_some() {
        all.extend(["--input".into(), "-".into()]);
    }
    let call = Call {
        args: all,
        input: input.map(|v| v.to_string()),
        tail,
        in_project: false,
    };
    let reply = github::run(project, call).await.map_err(trouble)?;
    if reply.code != 0 {
        return Err(refusal(&reply));
    }
    Ok(reply.out)
}

async fn graphql(
    project: &Path,
    host: &str,
    query: &str,
    variables: Value,
) -> Result<Value, Trouble> {
    Ok(graphql_data(project, host, query, variables).await?["repository"].clone())
}

async fn graphql_data(
    project: &Path,
    host: &str,
    query: &str,
    variables: Value,
) -> Result<Value, Trouble> {
    let body = json!({ "query": query, "variables": variables });
    let text = api(project, host, &["graphql"], Some(body), None).await?;
    let answer: Value = serde_json::from_str(&text)
        .map_err(|_| Trouble::Error("gh gave an answer that is not JSON.".into()))?;
    Ok(answer["data"].clone())
}

/// The repository a pull request goes to, and what is public.
struct Target {
    /// `owner/name`.
    repo: String,
    main: String,
    /// The main branch of the repository the branch is pushed to.
    own_main: String,
    public: bool,
}

async fn target(project: &Path, remote: &Remote) -> Result<Target, Trouble> {
    const QUERY: &str = "query($owner:String!,$name:String!){repository(owner:$owner,name:$name){nameWithOwner isPrivate visibility defaultBranchRef{name} parent{nameWithOwner isPrivate visibility defaultBranchRef{name}}}}";
    let found = graphql(
        project,
        &remote.host,
        QUERY,
        json!({ "owner": remote.owner, "name": remote.repo }),
    )
    .await?;
    if found.is_null() {
        return Err(Trouble::Block(PullRequestBlock::NoAccess));
    }
    let main = |v: &Value| {
        v["defaultBranchRef"]["name"]
            .as_str()
            .unwrap_or("main")
            .to_string()
    };
    // Unknown counts as public: the warning is then shown for nothing at worst.
    let public = |v: &Value| match v["visibility"].as_str() {
        Some(visibility) => visibility == "PUBLIC",
        None => v["isPrivate"] != true,
    };
    let to = if found["parent"].is_object() {
        &found["parent"]
    } else {
        &found
    };
    Ok(Target {
        repo: to["nameWithOwner"].as_str().unwrap_or_default().into(),
        main: main(to),
        own_main: main(&found),
        public: public(&found) || public(to),
    })
}

/// The pull request with a number, or the one of a branch: the open one, else the latest.
async fn find(
    project: &Path,
    remote: &Remote,
    repo: &str,
    number: Option<u32>,
    branch: &str,
) -> Result<Option<PullRequest>, Trouble> {
    let (owner, name) = repo.split_once('/').unwrap_or((repo, ""));
    let (query, variables) = match number {
        Some(number) => (
            state::by_number(),
            json!({ "owner": owner, "name": name, "number": number }),
        ),
        None => (
            state::by_branch(),
            json!({ "owner": owner, "name": name, "branch": branch }),
        ),
    };
    let found = graphql(project, &remote.host, &query, variables).await?;
    if number.is_some() {
        return Ok(state::read(&found["pullRequest"], &remote.host, repo));
    }
    let mine: Vec<PullRequest> = found["pullRequests"]["nodes"]
        .as_array()
        .into_iter()
        .flatten()
        // A branch of the same name in someone's fork is not this one.
        .filter(|p| {
            p["headRepositoryOwner"]["login"]
                .as_str()
                .is_some_and(|login| login.eq_ignore_ascii_case(&remote.owner))
        })
        .filter_map(|p| state::read(p, &remote.host, repo))
        .collect();
    let live =
        |p: &&PullRequest| matches!(p.state, PullRequestState::Open | PullRequestState::Draft);
    Ok(mine.iter().find(live).or(mine.first()).cloned())
}

// ---------------------------------------------------------------------------------------
// Looking

fn project_of(shared: &Arc<Shared>, session_id: &str) -> Result<PathBuf, String> {
    Ok(PathBuf::from(
        shared.session(session_id)?.info().project_path,
    ))
}

fn link_of(store: &Store, session_id: &str) -> Option<Link> {
    store.json_setting(&link_key(session_id)).ok().flatten()
}

/// Asks GitHub, when there can be a pull request at all. The texts come without secrets, and
/// only then cut: a value cut in two is not recognised.
async fn ask(
    shared: &Arc<Shared>,
    session_id: &str,
    project: &Path,
    local: &Local,
) -> Result<Option<PullRequest>, Trouble> {
    let Some(pull) = ask_github(shared, session_id, project, local).await? else {
        return Ok(None);
    };
    let mut pull = shared.vault.scrubber().scrub_json(&pull).unwrap_or(pull);
    for remark in &mut pull.remarks {
        remark.text = fix::cut(&evidence::hide_credentials(&remark.text), MAX_REMARK);
    }
    Ok(Some(pull))
}

async fn ask_github(
    shared: &Arc<Shared>,
    session_id: &str,
    project: &Path,
    local: &Local,
) -> Result<Option<PullRequest>, Trouble> {
    let link = link_of(&shared.store, session_id).filter(|l| l.host == local.remote.host);
    let branch = local.branch.clone().unwrap_or_default();
    let main = local.on_main();
    let mut linked = None;
    if let Some(link) = link.filter(|l| main || l.branch == branch) {
        linked = find(project, &local.remote, &link.repo, Some(link.number), "").await?;
        if open_pull(linked.clone()).is_some() {
            return Ok(linked);
        }
    }
    if main || local.pushed().is_none() {
        return Ok(linked);
    }
    let target = target(project, &local.remote).await?;
    // After a merged one the branch may have another, opened elsewhere.
    let found = find(project, &local.remote, &target.repo, None, &branch).await?;
    Ok(found.or(linked))
}

async fn view(
    shared: &Arc<Shared>,
    session_id: &str,
    now: bool,
) -> Result<PullRequestView, String> {
    let project = project_of(shared, session_id)?;
    let folder = project.clone();
    let local = match blocking(move || local(&folder)).await? {
        Ok(local) => local,
        Err(block) => {
            return Ok(PullRequestView {
                block: Some(block),
                ..Default::default()
            })
        }
    };
    let _one = LOOKING.lock().await;
    let seen = lock(&SEEN)
        .get(session_id)
        .filter(|s| s.branch == local.branch)
        .cloned()
        .unwrap_or_default();
    let pause = if now {
        NOW_MS
    } else if seen.failures > 0 {
        (60_000 << seen.failures.min(5)).min(MAX_PAUSE_MS)
    } else {
        FRESH_MS
    };
    let time = now_ms();
    let seen = if seen.tried_at > 0 && time.saturating_sub(seen.tried_at) < pause {
        seen
    } else {
        let next = match ask(shared, session_id, &project, &local).await {
            Ok(pull) => Seen {
                branch: local.branch.clone(),
                pull,
                checked_at: Some(time),
                tried_at: time,
                ..Default::default()
            },
            Err(trouble) => {
                let (block, error) = match trouble {
                    Trouble::Block(block) => (Some(block), None),
                    Trouble::Error(error) => (None, Some(error)),
                };
                Seen {
                    branch: local.branch.clone(),
                    block,
                    error,
                    tried_at: time,
                    failures: seen.failures + 1,
                    ..seen
                }
            }
        };
        lock(&SEEN).insert(session_id.to_string(), next.clone());
        next
    };
    let (ahead, changed) = if seen.pull.is_some() {
        blocking(move || (local.ahead(), local.changes().len() as u32)).await?
    } else {
        (0, 0)
    };
    Ok(PullRequestView {
        pull: seen.pull,
        block: seen.block,
        error: seen.error,
        checked_at: seen.checked_at,
        ahead,
        changed,
    })
}

// ---------------------------------------------------------------------------------------
// Preparing and sending

fn open_pull(pull: Option<PullRequest>) -> Option<PullRequest> {
    pull.filter(|p| matches!(p.state, PullRequestState::Open | PullRequestState::Draft))
}

async fn prepare(shared: &Arc<Shared>, session_id: &str) -> Result<PullRequestDraft, String> {
    let project = project_of(shared, session_id)?;
    let folder = project.clone();
    let blocked = |block| PullRequestDraft {
        block: Some(block),
        ..Default::default()
    };
    let local = match blocking(move || local(&folder)).await? {
        Ok(local) => local,
        Err(block) => return Ok(blocked(block)),
    };
    let target = match target(&project, &local.remote).await {
        Ok(target) => target,
        Err(Trouble::Block(block)) => return Ok(blocked(block)),
        Err(Trouble::Error(error)) => return Err(error),
    };
    let found = ask(shared, session_id, &project, &local)
        .await
        .map_err(Trouble::text)?;
    let pull = open_pull(found).filter(|p| Some(&p.branch) == local.branch.as_ref());
    let title = shared.session(session_id)?.info().title;
    let mine = evidence::changed_files(&shared.store, session_id)?;
    let mut draft = blocking(move || drafted(&local, &target, pull, &title, &mine)).await?;
    // Texts are cleaned before they are shown, so that sending them changes nothing.
    let clean = |text: &str| public_text(shared, text, &project);
    draft.title = clean(&draft.title);
    draft.commits = draft.commits.iter().map(|c| clean(c)).collect();
    draft.template = draft.template.as_deref().map(clean);
    Ok(draft)
}

fn drafted(
    local: &Local,
    target: &Target,
    pull: Option<PullRequest>,
    title: &str,
    mine: &BTreeSet<String>,
) -> PullRequestDraft {
    let root = &local.root;
    let base = pull.as_ref().map_or(&target.main, |p| &p.base).clone();
    let main = |b: &String| *b == target.main || *b == target.own_main || *b == base;
    let current = local.branch.clone().filter(|b| !main(b));
    let since = format!("refs/remotes/{}/{base}", local.remote.name);
    let known = line(root, &["rev-parse", "--verify", "-q", &since]).is_some();
    let commits: Vec<String> = known
        .then(|| {
            let count = MAX_COMMITS.to_string();
            line(
                root,
                &[
                    "log",
                    "--format=%s",
                    "-n",
                    &count,
                    &format!("{since}..HEAD"),
                ],
            )
        })
        .flatten()
        .unwrap_or_default()
        .lines()
        .map(str::to_string)
        .collect();
    let files = known
        .then(|| {
            safe_git::query(
                root,
                &[
                    "diff",
                    "--name-only",
                    "--no-renames",
                    "--no-ext-diff",
                    "--no-textconv",
                    "--ignore-submodules=all",
                    "-z",
                    &format!("{since}...HEAD"),
                ],
            )
        })
        .flatten()
        .unwrap_or_default()
        .split('\0')
        .filter(|p| !p.is_empty())
        .map(str::to_string)
        .collect();
    let mine: BTreeSet<String> = mine
        .iter()
        .map(|p| match local.prefix.as_str() {
            "" => p.clone(),
            prefix => format!("{prefix}/{p}"),
        })
        .collect();
    let all = local.changes();
    let more_changes = all.len().saturating_sub(MAX_CHANGES) as u32;
    let changes = all
        .into_iter()
        .take(MAX_CHANGES)
        .map(|(path, status)| PullRequestChange {
            stamp: local.stamp(&path),
            picked: mine.contains(&path) && !holds_secrets(&path),
            path,
            status,
        })
        .collect();
    let first = title.lines().next().unwrap_or_default().trim();
    PullRequestDraft {
        block: None,
        repo: target.repo.clone(),
        from: local.remote.full(),
        public: target.public,
        base,
        new_branch: current.is_none(),
        branch: current.unwrap_or_else(|| branch_name(root, &local.remote.name, title)),
        head: local.head.clone(),
        changes,
        more_changes,
        title: match &commits[..] {
            [only] => only.clone(),
            _ => first.chars().take(72).collect(),
        },
        commits,
        files,
        template: template(root),
        number: pull.map(|p| p.number),
    }
}

/// Without values of secrets and folders of this computer: strangers will read it.
fn public_text(shared: &Shared, text: &str, project: &Path) -> String {
    let text = shared.vault.scrubber().scrub(text).into_owned();
    evidence::without_folders(&evidence::hide_known_credentials(&text), project)
}

const CHANGED: &str =
    "The project changed since you opened this window. Look at it again, then send it.";

async fn send_now(
    shared: &Arc<Shared>,
    session_id: &str,
    send: PullRequestSend,
) -> Result<ResponseData, String> {
    let project = project_of(shared, session_id)?;
    let clean = |text: &str| public_text(shared, text, &project);
    let texts = PullRequestTexts {
        title: clean(&send.texts.title),
        body: clean(&send.texts.body),
        message: clean(&send.texts.message),
    };
    if texts != send.texts {
        return Ok(ResponseData::PullRequestSent {
            view: None,
            cleaned: Some(texts),
        });
    }
    let title = texts.title.trim();
    if send.open && title.is_empty() {
        return Err("The pull request needs a title.".into());
    }
    let _one = SENDING.lock().await;
    let folder = project.clone();
    let local = blocking(move || local(&folder))
        .await?
        .map_err(|block| Trouble::Block(block).text())?;
    at_rest(shared, &local.root).await?;
    if local.head != send.head || local.remote.full() != send.from {
        return Err(CHANGED.into());
    }
    let target = target(&project, &local.remote)
        .await
        .map_err(Trouble::text)?;
    if target.repo != send.repo {
        return Err(CHANGED.into());
    }
    let (root, branch, base) = (local.root.clone(), send.branch.trim(), send.base.trim());
    for name in [branch, base] {
        let given = name.to_string();
        let folder = root.clone();
        let fine = blocking(move || {
            !given.starts_with('-')
                && given.len() <= 200
                && line(&folder, &["check-ref-format", "--branch", &given]).as_ref() == Some(&given)
        })
        .await?;
        if !fine {
            return Err(format!("\"{name}\" is not a name for a branch."));
        }
    }
    if [base, &target.main, &target.own_main].contains(&branch) {
        return Err(format!(
            "Henia does not push to {branch}. Choose another branch."
        ));
    }
    // The files as the user saw them, before anything changes.
    let (now, picks) = (local.clone(), send.files.clone());
    let same = blocking(move || {
        let there: BTreeSet<String> = now.changes().into_iter().map(|(p, _)| p).collect();
        picks
            .iter()
            .all(|p| there.contains(&p.path) && now.stamp(&p.path) == p.stamp)
    })
    .await?;
    if !same {
        return Err(CHANGED.into());
    }

    let created = local.branch.as_deref() != Some(branch);
    if created {
        let there = format!("refs/heads/{branch}");
        let taken = git(
            &root,
            &["ls-remote", "--heads", "--", &local.remote.name, &there],
            None,
        )
        .await?;
        if !taken.is_empty() {
            return Err(format!("The branch {branch} is on GitHub already."));
        }
        git(&root, &["switch", "--no-track", "-c", branch], None).await?;
    }
    if !send.files.is_empty() {
        let list: String = send.files.iter().map(|f| format!("{}\0", f.path)).collect();
        let listed = ["--pathspec-from-file=-", "--pathspec-file-nul"];
        let literal = "--literal-pathspecs";
        git(
            &root,
            &[literal, "add", "-A", listed[0], listed[1]],
            Some(list.clone()),
        )
        .await?;
        let message = match texts.message.trim() {
            "" => title,
            message => message,
        };
        // Only these files, whatever else the user has staged.
        git(
            &root,
            &[
                literal, "commit", "-m", message, "--only", listed[0], listed[1],
            ],
            Some(list),
        )
        .await?;
    }
    let head = git(&root, &["rev-parse", "HEAD"], None).await?;
    let to = format!("{head}:refs/heads/{branch}");
    git(
        &root,
        &[
            "push",
            "--no-follow-tags",
            "--recurse-submodules=check",
            &local.remote.name,
            &to,
        ],
        None,
    )
    .await
    .map_err(|e| {
        if e.contains("non-fast-forward") || e.contains("fetch first") {
            format!("GitHub has commits on {branch} that are not here. Get them with git pull, then try again. Henia never overwrites a branch.")
        } else {
            e
        }
    })?;
    if created {
        let there = format!("--set-upstream-to={}/{branch}", local.remote.name);
        let _ = git(&root, &["branch", &there, branch], None).await;
    }

    let known = if send.open {
        let found = find(&project, &local.remote, &target.repo, None, branch).await;
        match open_pull(found.map_err(Trouble::text)?) {
            Some(pull) => Some(pull.number),
            None => {
                let body = json!({
                    "title": title,
                    "head": format!("{}:{branch}", local.remote.owner),
                    "base": base,
                    "body": texts.body,
                    "draft": send.draft,
                });
                let path = format!("repos/{}/pulls", target.repo);
                let answer = api(
                    &project,
                    &local.remote.host,
                    &["--method", "POST", &path],
                    Some(body),
                    None,
                )
                .await
                .map_err(Trouble::text)?;
                let answer: Value = serde_json::from_str(&answer).unwrap_or_default();
                answer["number"].as_u64().map(|n| n as u32)
            }
        }
    } else {
        None
    };
    if let Some(number) = known {
        shared.store.set_json_setting(
            &link_key(session_id),
            &Link {
                host: local.remote.host.clone(),
                repo: target.repo.clone(),
                number,
                branch: branch.into(),
            },
        )?;
    }
    lock(&SEEN).remove(session_id);
    Ok(ResponseData::PullRequestSent {
        view: Some(view(shared, session_id, true).await?),
        cleaned: None,
    })
}

/// No agent works anywhere in the repository: a commit would take half of its work, and
/// another branch would be pulled from under it.
async fn at_rest(shared: &Arc<Shared>, root: &Path) -> Result<(), String> {
    let busy: Vec<(PathBuf, String)> = shared
        .store
        .load_sessions()?
        .into_iter()
        .filter(|i| shared.loaded_session(&i.id).is_some_and(|s| s.is_busy()))
        .map(|i| (PathBuf::from(i.project_path), i.title))
        .collect();
    let root = root.to_path_buf();
    let found = blocking(move || {
        let here = root.canonicalize().ok();
        busy.into_iter().find(|(folder, _)| {
            let theirs = workspace::repo_root(folder).ok();
            theirs.and_then(|r| r.canonicalize().ok()) == here
        })
    })
    .await?;
    match found {
        Some((_, title)) => Err(format!(
            "\"{title}\" is working in this repository. Try again when it has finished."
        )),
        None => Ok(()),
    }
}

// ---------------------------------------------------------------------------------------
// Back to the agent

/// The failed checks with the ends of their logs, without values of secrets.
async fn failures(
    shared: &Shared,
    project: &Path,
    host: &str,
    repo: &str,
    failed: &[PullRequestCheck],
) -> String {
    let scrubber = shared.vault.scrubber();
    let mut logs = Vec::new();
    let mut read = 0;
    for check in failed {
        let job = check
            .url
            .as_deref()
            .filter(|_| check.log && read < MAX_LOGS);
        let mut log = None;
        if let Some(job) = job.and_then(fix::job_of) {
            let path = format!("repos/{repo}/actions/jobs/{job}/logs");
            log = api(project, host, &[&path], None, Some(400_000))
                .await
                .ok()
                .map(|text| fix::excerpt(&scrubber.scrub(&fix::bare(&text))));
            read += usize::from(log.is_some());
        }
        logs.push(log);
    }
    fix::failures(failed, &logs)
}

async fn give_to_agent(
    shared: &Arc<Shared>,
    session_id: &str,
    what: PullRequestFix,
) -> Result<Option<String>, String> {
    let project = project_of(shared, session_id)?;
    let folder = project.clone();
    let local = blocking(move || local(&folder))
        .await?
        .map_err(|block| Trouble::Block(block).text())?;
    let pull = ask(shared, session_id, &project, &local)
        .await
        .map_err(Trouble::text)?
        .ok_or("This session has no pull request.")?;
    let data = match what {
        PullRequestFix::Ci => {
            if pull.failed.is_empty() {
                return Err("No check of the pull request has failed.".into());
            }
            failures(
                shared,
                &project,
                &local.remote.host,
                &pull.repo,
                &pull.failed,
            )
            .await
        }
        PullRequestFix::Remarks => {
            if pull.remarks.is_empty() {
                return Err("The pull request has no open remarks.".into());
            }
            fix::remarks(&pull)
        }
    };
    let text = fix::message(what, pull.number, &data);
    shared
        .session(session_id)?
        .send_message(text, Delivery::Queue)
}

#[cfg(test)]
#[path = "pull_request_tests.rs"]
mod tests;
