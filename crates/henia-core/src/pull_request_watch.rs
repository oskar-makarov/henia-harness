//! What happens in a project's repository, for the tasks that events start: one question to
//! GitHub for the commits, the pull requests and the remarks, and the answer read into plain
//! values. Only the project's people and the apps installed in the repository count: a
//! stranger's pull request or comment never starts an agent.

use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};

use henia_protocol::{PullRequestBlock, PullRequestCheck};
use serde_json::{json, Value};

use super::{blocking, evidence, fix, graphql_data, line, local, state, target, Trouble};
use crate::app::Shared;
use crate::lock;

/// Pull requests looked at, the last updated first.
const PULLS: u32 = 30;
/// Characters of one remark, and of a title or a branch.
const MAX_REMARK: usize = 4_000;
const MAX_NAME: usize = 200;

const COMMIT: &str = "oid committedDate statusCheckRollup{contexts(first:100){totalCount nodes{__typename \
... on CheckRun{databaseId name status conclusion startedAt detailsUrl checkSuite{app{slug} workflowRun{workflow{name}}}} \
... on StatusContext{context state targetUrl}}}}";
const REMARKS: &str = "reviewThreads(last:30){nodes{path line comments(last:5){nodes{id createdAt body url authorAssociation author{__typename login}}}}} \
reviews(last:10){nodes{id submittedAt body url authorAssociation author{__typename login}}} \
comments(last:10){nodes{id createdAt body url authorAssociation author{__typename login}}}";

/// What the tasks of one project want to know.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Wanted {
    pub commits: bool,
    pub remarks: bool,
}

/// The last commit of a branch or of a pull request.
#[derive(Clone, Debug, Default)]
pub(crate) struct Head {
    /// `None` for a branch looked at by itself.
    pub number: Option<u32>,
    pub branch: String,
    pub title: String,
    pub url: Option<String>,
    pub oid: String,
    /// Every check has ended.
    pub ended: bool,
    pub green: bool,
    pub failed: Vec<PullRequestCheck>,
    /// The project's own commit, made while an event's run was going on.
    pub own: bool,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct Remark {
    pub id: String,
    /// GitHub's time.
    pub at: u64,
    pub title: String,
    pub url: Option<String>,
    pub text: String,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct Look {
    pub host: String,
    /// The repository of the pull requests, and the one the project pushes to.
    pub repo: String,
    pub from: String,
    /// The watched branch, or the main one.
    pub branch: Option<Head>,
    pub pulls: Vec<Head>,
    /// The newest number of all, strangers' ones included.
    pub newest: u32,
    pub remarks: Vec<Remark>,
}

pub(crate) struct Refused {
    pub block: Option<PullRequestBlock>,
    pub error: Option<String>,
}

impl From<Trouble> for Refused {
    fn from(trouble: Trouble) -> Self {
        match trouble {
            Trouble::Block(block) => Self {
                block: Some(block),
                error: None,
            },
            Trouble::Error(error) => Self {
                block: None,
                error: Some(error),
            },
        }
    }
}

/// The repository pull requests go to and its main branch change next to never: they are
/// asked for once while Henia is open.
static TARGETS: LazyLock<Mutex<HashMap<String, String>>> = LazyLock::new(Default::default);

fn name(text: &str) -> String {
    fix::cut(&fix::plain(text).replace('\n', " "), MAX_NAME)
}

fn time(value: &Value) -> u64 {
    value
        .as_str()
        .and_then(|t| chrono::DateTime::parse_from_rfc3339(t).ok())
        .map_or(0, |t| t.timestamp_millis().max(0) as u64)
}

fn oid(commit: &Value) -> Option<String> {
    commit["oid"]
        .as_str()
        .filter(|o| o.len() >= 40 && o.bytes().all(|b| b.is_ascii_hexdigit()))
        .map(str::to_string)
}

/// The question. A branch filter that is not there must not be sent as an empty one.
fn question(wanted: Wanted, branch: bool) -> String {
    let (mut variables, filter) = match branch {
        true => (",$branch:String!".to_string(), ",headRefName:$branch"),
        false => (String::new(), ""),
    };
    // GitHub refuses a question that names something it does not use.
    if branch && wanted.commits {
        variables.push_str(",$ref:String!");
    }
    // The time is always asked for: it tells the agent's own commits from others.
    let commit = if wanted.commits {
        COMMIT
    } else {
        "oid committedDate"
    };
    let remarks = if wanted.remarks { REMARKS } else { "" };
    let head = match (wanted.commits, branch) {
        (false, _) => String::new(),
        (_, true) => {
            format!("head:ref(qualifiedName:$ref){{name target{{... on Commit{{{COMMIT}}}}}}}")
        }
        (_, false) => format!("head:defaultBranchRef{{name target{{... on Commit{{{COMMIT}}}}}}}"),
    };
    format!(
        "query($owner:String!,$name:String!,$toOwner:String!,$toName:String!{variables}){{viewer{{login}} \
         from:repository(owner:$owner,name:$name){{nameWithOwner {head}}} \
         to:repository(owner:$toOwner,name:$toName){{pullRequests(states:OPEN,first:{PULLS},orderBy:{{field:UPDATED_AT,direction:DESC}}{filter}){{nodes{{\
         number url title headRefName authorAssociation author{{__typename login}} commits(last:1){{nodes{{commit{{{commit}}}}}}} {remarks}}}}}}}}}"
    )
}

fn head(commit: &Value, host: &str, repo: &str) -> Option<(Head, u64)> {
    let checks = state::checks(&commit["statusCheckRollup"]["contexts"], host, repo);
    Some((
        Head {
            oid: oid(commit)?,
            ended: checks.pending == 0,
            green: checks.pending == 0 && checks.failed.is_empty() && checks.passed > 0,
            failed: checks.failed,
            ..Default::default()
        },
        time(&commit["committedDate"]),
    ))
}

/// Reads an answer. With every head comes when its commit was made.
fn read(data: &Value, host: &str, from: &str, repo: &str) -> (Look, HashMap<String, u64>) {
    let mut look = Look {
        host: host.into(),
        repo: repo.into(),
        from: from.into(),
        ..Default::default()
    };
    let mut made = HashMap::new();
    let me = state::text(&data["viewer"]["login"]);
    let there = &data["from"]["head"];
    if let Some((found, at)) = head(&there["target"], host, from) {
        let branch = name(&state::text(&there["name"]));
        made.insert(found.oid.clone(), at);
        look.branch = Some(Head {
            url: Some(format!("https://{host}/{from}/commit/{}", found.oid)),
            title: branch.clone(),
            branch,
            ..found
        });
    }
    let pulls = data["to"]["pullRequests"]["nodes"].as_array();
    for pull in pulls.into_iter().flatten() {
        let Some(number) = pull["number"].as_u64().map(|n| n as u32) else {
            continue;
        };
        look.newest = look.newest.max(number);
        // The code and the words of a stranger's pull request are not given to an agent that
        // nobody watches.
        if !state::belongs(pull) {
            continue;
        }
        let title = format!("#{number} {}", name(&state::text(&pull["title"])));
        let commit = &pull["commits"]["nodes"][0]["commit"];
        if let Some((found, at)) = head(commit, host, repo) {
            made.insert(found.oid.clone(), at);
            look.pulls.push(Head {
                number: Some(number),
                branch: name(&state::text(&pull["headRefName"])),
                title: title.clone(),
                url: state::https(&pull["url"]),
                ..found
            });
        }
        let author = state::text(&pull["author"]["login"]);
        let mut add = |said: &Value, at: &Value, place: String| {
            let who = state::text(&said["author"]["login"]);
            let text = state::visible(&state::text(&said["body"]));
            let id = state::text(&said["id"]);
            // The agent writes under the account of `gh`: its own words must not start it.
            if id.is_empty()
                || text.is_empty()
                || !state::belongs(said)
                || who == me
                || who == author
            {
                return;
            }
            look.remarks.push(Remark {
                id,
                at: time(at),
                title: title.clone(),
                url: state::https(&said["url"]),
                text: format!("Remark of {who}{place}:\n{text}"),
            });
        };
        for thread in pull["reviewThreads"]["nodes"]
            .as_array()
            .into_iter()
            .flatten()
        {
            let place = match (thread["path"].as_str(), thread["line"].as_u64()) {
                (Some(path), Some(line)) => format!(" on {}:{line}", fix::plain(path)),
                (Some(path), None) => format!(" on {}", fix::plain(path)),
                _ => String::new(),
            };
            for said in thread["comments"]["nodes"].as_array().into_iter().flatten() {
                add(said, &said["createdAt"], place.clone());
            }
        }
        for said in pull["reviews"]["nodes"].as_array().into_iter().flatten() {
            add(said, &said["submittedAt"], String::new());
        }
        for said in pull["comments"]["nodes"].as_array().into_iter().flatten() {
            // Apps write reports here on every push; their reviews come as reviews.
            if said["author"]["__typename"] != "Bot" {
                add(said, &said["createdAt"], String::new());
            }
        }
    }
    (look, made)
}

/// Asks GitHub once. `runs`: when runs of events went on in this project; a commit made
/// then and present in the project's repository is the agent's own.
pub(crate) async fn look(
    shared: &Shared,
    project: &Path,
    branch: Option<&str>,
    wanted: Wanted,
    runs: Vec<(u64, u64)>,
) -> Result<Look, Refused> {
    let folder = project.to_path_buf();
    let failed = |error: String| Refused {
        block: None,
        error: Some(error),
    };
    let local = blocking(move || local(&folder))
        .await
        .map_err(failed)?
        .map_err(|block| Refused::from(Trouble::Block(block)))?;
    let remote = &local.remote;
    let from = remote.full();
    let key = format!("{}/{from}", remote.host);
    let known = lock(&TARGETS).get(&key).cloned();
    let repo = match known {
        Some(repo) => repo,
        None => {
            let repo = target(project, remote).await?.repo;
            lock(&TARGETS).insert(key, repo.clone());
            repo
        }
    };
    let (to_owner, to_name) = repo.split_once('/').unwrap_or((&repo, ""));
    let mut variables = json!({
        "owner": remote.owner, "name": remote.repo, "toOwner": to_owner, "toName": to_name,
    });
    if let Some(branch) = branch {
        variables["branch"] = json!(branch);
        if wanted.commits {
            variables["ref"] = json!(format!("refs/heads/{branch}"));
        }
    }
    let data = graphql_data(
        project,
        &remote.host,
        &question(wanted, branch.is_some()),
        variables,
    )
    .await?;
    if !data["from"].is_object() || !data["to"].is_object() {
        return Err(Trouble::Block(PullRequestBlock::NoAccess).into());
    }
    let (mut look, made) = read(&data, &remote.host, &from, &repo);
    let during: Vec<String> = made
        .into_iter()
        .filter(|(_, at)| runs.iter().any(|(start, end)| (start..=end).contains(&at)))
        .map(|(oid, _)| oid)
        .collect();
    if !during.is_empty() {
        let root = local.root.clone();
        let own = blocking(move || own(&root, during)).await.map_err(failed)?;
        for head in look.branch.iter_mut().chain(&mut look.pulls) {
            head.own = own.contains(&head.oid);
        }
    }
    let scrubber = shared.vault.scrubber();
    for remark in &mut look.remarks {
        let text = scrubber.scrub(&remark.text).into_owned();
        remark.text = fix::cut(&evidence::hide_credentials(&text), MAX_REMARK);
    }
    Ok(look)
}

fn own(root: &Path, commits: Vec<String>) -> BTreeSet<String> {
    commits
        .into_iter()
        .filter(|oid| {
            let object = format!("{oid}^{{commit}}");
            line(root, &["rev-parse", "--verify", "-q", &object]).is_some()
        })
        .collect()
}

/// What failed at a commit, for the agent.
pub(crate) async fn failures(shared: &Shared, project: &Path, look: &Look, head: &Head) -> String {
    // A pull request's checks ran in its repository, a branch's in the one it was pushed to.
    let repo = match head.number {
        Some(_) => &look.repo,
        None => &look.from,
    };
    super::failures(shared, project, &look.host, repo, &head.failed).await
}

/// Text of a program for the agent: without values of secrets, then without what a reader
/// does not see.
pub(crate) fn clean(shared: &Shared, text: &str) -> String {
    let text = shared.vault.scrubber().scrub(text).into_owned();
    evidence::hide_credentials(&fix::plain(&text))
}

/// Whether git takes it for a branch's name.
pub(crate) async fn branch_fits(branch: &str) -> bool {
    let given = branch.to_string();
    let folder: PathBuf = std::env::temp_dir();
    !branch.starts_with('-')
        && branch.len() <= MAX_NAME
        && blocking(move || {
            line(&folder, &["check-ref-format", "--branch", &given]).as_ref() == Some(&given)
        })
        .await
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn person(association: &str, login: &str) -> Value {
        json!({ "id": format!("{login}-1"), "body": format!("said by {login}<!-- hidden -->"), "createdAt": "2026-12-20T10:00:00Z",
            "submittedAt": "2026-12-20T10:00:00Z", "url": "https://github.com/a/b/pull/7#x",
            "authorAssociation": association, "author": { "__typename": if login.ends_with("bot") { "Bot" } else { "User" }, "login": login } })
    }

    fn pull(number: u32, association: &str, author: &str) -> Value {
        json!({ "number": number, "url": format!("https://github.com/a/b/pull/{number}"), "title": "Fix\u{202e} it", "headRefName": "fix",
            "authorAssociation": association, "author": { "__typename": "User", "login": author },
            "commits": { "nodes": [{ "commit": { "oid": format!("{number:040x}"), "committedDate": "2026-12-20T10:00:00Z",
                "statusCheckRollup": { "contexts": { "totalCount": 1, "nodes": [{ "__typename": "StatusContext", "context": "ci", "state": "FAILURE" }] } } } }] },
            "reviewThreads": { "nodes": [{ "path": "a.rs", "line": 3, "comments": { "nodes": [
                person("MEMBER", "sam"), person("NONE", "stranger"), person("OWNER", "me"), person("NONE", "review-bot") ] } }] },
            "reviews": { "nodes": [person("COLLABORATOR", "kim")] },
            "comments": { "nodes": [person("NONE", "report-bot"), person("MEMBER", author)] } })
    }

    #[test]
    fn only_the_projects_people_count_and_not_the_agents_account() {
        let data = json!({ "viewer": { "login": "me" }, "from": { "nameWithOwner": "a/b" },
            "to": { "pullRequests": { "nodes": [pull(9, "NONE", "stranger"), pull(7, "MEMBER", "robin")] } } });
        let (look, made) = read(&data, "github.com", "a/b", "a/b");
        assert_eq!(look.newest, 9);
        assert!(look.branch.is_none());
        assert_eq!(
            look.pulls.len(),
            1,
            "a stranger's pull request is not there"
        );
        let head = &look.pulls[0];
        assert_eq!((head.title.as_str(), head.number), ("#7 Fix it", Some(7)));
        assert!(head.ended && !head.green && head.failed.len() == 1);
        assert_eq!(made[&head.oid], 1_797_760_800_000);
        let said: Vec<&str> = look.remarks.iter().map(|r| r.text.as_str()).collect();
        assert_eq!(
            said,
            [
                "Remark of sam on a.rs:3:\nsaid by sam",
                "Remark of review-bot on a.rs:3:\nsaid by review-bot",
                "Remark of kim:\nsaid by kim",
            ]
        );
    }

    #[test]
    fn the_question_asks_only_for_what_is_wanted() {
        for (commits, remarks, branch) in (0..8).map(|n| (n & 1 != 0, n & 2 != 0, n & 4 != 0)) {
            let text = question(Wanted { commits, remarks }, branch);
            assert_eq!(
                text.matches('{').count(),
                text.matches('}').count(),
                "{text}"
            );
            let (head, body) = text.split_once("){").unwrap();
            for name in head.split('$').skip(1) {
                let name = name.split(':').next().unwrap();
                assert!(
                    body.contains(&format!("${name}")),
                    "{name} is not used: {text}"
                );
            }
            assert_eq!(text.contains("statusCheckRollup"), commits);
            assert_eq!(text.contains("reviewThreads"), remarks);
            assert_eq!(text.contains("headRefName:$branch"), branch);
            assert!(text.contains("committedDate"));
        }
    }

    #[tokio::test]
    async fn a_branch_is_a_name_and_not_an_option() {
        assert!(branch_fits("feat/cart-2").await);
        for bad in ["-x", "--upload-pack=x", "a b", "a..b", "", "a\nb", "@{-1}"] {
            assert!(!branch_fits(bad).await, "{bad:?}");
        }
    }
}
