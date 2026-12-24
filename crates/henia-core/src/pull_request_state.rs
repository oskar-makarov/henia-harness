//! How a pull request stands, read from GitHub's answer.

use std::collections::HashMap;

use henia_protocol::{
    PullRequest, PullRequestCheck, PullRequestRemark, PullRequestReview, PullRequestState,
};
use serde_json::Value;

const FIELDS: &str = "number url title state isDraft mergeable reviewDecision headRefName baseRefName headRepositoryOwner{login} \
commits(last:1){nodes{commit{statusCheckRollup{contexts(first:100){totalCount nodes{__typename \
... on CheckRun{databaseId name status conclusion startedAt detailsUrl checkSuite{app{slug} workflowRun{workflow{name}}}} \
... on StatusContext{context state targetUrl}}}}}}} \
reviewThreads(last:60){nodes{isResolved path line comments(first:20){nodes{body url authorAssociation author{__typename login}}}}} \
latestReviews(first:20){nodes{state body url authorAssociation author{__typename login}}}";

pub(super) fn by_number() -> String {
    format!("query($owner:String!,$name:String!,$number:Int!){{repository(owner:$owner,name:$name){{pullRequest(number:$number){{{FIELDS}}}}}}}")
}

pub(super) fn by_branch() -> String {
    format!("query($owner:String!,$name:String!,$branch:String!){{repository(owner:$owner,name:$name){{pullRequests(headRefName:$branch,first:10,orderBy:{{field:CREATED_AT,direction:DESC}}){{nodes{{{FIELDS}}}}}}}}}")
}

pub(super) fn text(value: &Value) -> String {
    value.as_str().unwrap_or_default().to_string()
}

/// An address the interface may open.
pub(super) fn https(value: &Value) -> Option<String> {
    value
        .as_str()
        .filter(|u| u.starts_with("https://"))
        .map(str::to_string)
}

/// People with a role in the repository, and the apps installed in it.
pub(super) fn belongs(comment: &Value) -> bool {
    matches!(
        comment["authorAssociation"].as_str(),
        Some("OWNER" | "MEMBER" | "COLLABORATOR")
    ) || comment["author"]["__typename"] == "Bot"
}

/// What the author wrote, without what a reader of the page does not see: a comment hidden
/// in the text could speak to the agent behind the user's back.
pub(super) fn visible(body: &str) -> String {
    let mut out = String::new();
    let mut rest = body;
    while let Some(at) = rest.find("<!--") {
        out.push_str(&rest[..at]);
        rest = rest[at..].split_once("-->").map_or("", |(_, after)| after);
    }
    out.push_str(rest);
    super::fix::plain(&out).trim().to_string()
}

/// The checks of one commit.
#[derive(Clone, Debug, Default)]
pub(super) struct Checks {
    pub passed: u32,
    pub pending: u32,
    pub skipped: u32,
    /// Checks beyond the first hundred.
    pub unread: u32,
    pub failed: Vec<PullRequestCheck>,
}

pub(super) fn checks(contexts: &Value, host: &str, repo: &str) -> Checks {
    let nodes: Vec<&Value> = contexts["nodes"].as_array().into_iter().flatten().collect();
    // A check that ran again is there twice: the later one counts.
    let mut latest: HashMap<(String, String), &Value> = HashMap::new();
    let mut order = Vec::new();
    for node in &nodes {
        let workflow = text(&node["checkSuite"]["workflowRun"]["workflow"]["name"]);
        let name = node["name"].as_str().or(node["context"].as_str());
        let key = (workflow, name.unwrap_or_default().to_string());
        match latest.get(&key) {
            None => {
                order.push(key.clone());
                latest.insert(key, node);
            }
            Some(other) if text(&node["startedAt"]) > text(&other["startedAt"]) => {
                latest.insert(key, node);
            }
            Some(_) => {}
        }
    }
    let (mut passed, mut pending, mut skipped) = (0, 0, 0);
    let mut failed = Vec::new();
    for key in order {
        let node = latest[&key];
        let run = node["__typename"] == "CheckRun";
        let result = if !run {
            text(&node["state"])
        } else if node["status"] == "COMPLETED" {
            text(&node["conclusion"])
        } else {
            "PENDING".into()
        };
        match result.as_str() {
            "SUCCESS" => passed += 1,
            "SKIPPED" | "NEUTRAL" | "CANCELLED" => skipped += 1,
            "FAILURE" | "ERROR" | "TIMED_OUT" | "STARTUP_FAILURE" | "ACTION_REQUIRED" => {
                let (workflow, name) = key;
                // The address of a job is built here: the one in the answer is whatever the
                // check's author gave.
                let job = node["databaseId"]
                    .as_u64()
                    .filter(|_| run && node["checkSuite"]["app"]["slug"] == "github-actions");
                failed.push(PullRequestCheck {
                    name: super::fix::plain(&if workflow.is_empty() {
                        name
                    } else {
                        format!("{workflow} / {name}")
                    }),
                    log: job.is_some(),
                    url: match job {
                        Some(job) => Some(format!("https://{host}/{repo}/runs/{job}")),
                        None => https(&node["detailsUrl"]).or(https(&node["targetUrl"])),
                    },
                });
            }
            _ => pending += 1,
        }
    }
    let total = contexts["totalCount"].as_u64().unwrap_or(0) as usize;
    Checks {
        passed,
        pending,
        skipped,
        unread: total.saturating_sub(nodes.len()) as u32,
        failed,
    }
}

pub(super) fn read(pull: &Value, host: &str, repo: &str) -> Option<PullRequest> {
    let number = pull["number"].as_u64()? as u32;
    let checks = checks(
        &pull["commits"]["nodes"][0]["commit"]["statusCheckRollup"]["contexts"],
        host,
        repo,
    );
    let mut remarks = Vec::new();
    let mut outside = 0;
    let threads = pull["reviewThreads"]["nodes"].as_array();
    for thread in threads.into_iter().flatten() {
        if thread["isResolved"] == true {
            continue;
        }
        let comments: Vec<&Value> = thread["comments"]["nodes"]
            .as_array()
            .into_iter()
            .flatten()
            .collect();
        let known: Vec<&&Value> = comments.iter().filter(|c| belongs(c)).collect();
        let Some(first) = known.first() else {
            outside += 1;
            continue;
        };
        let said: Vec<String> = known
            .iter()
            .enumerate()
            .map(|(i, c)| match i {
                0 => visible(&text(&c["body"])),
                _ => format!(
                    "{}: {}",
                    text(&c["author"]["login"]),
                    visible(&text(&c["body"]))
                ),
            })
            .collect();
        remarks.push(PullRequestRemark {
            author: text(&first["author"]["login"]),
            path: thread["path"].as_str().map(super::fix::plain),
            line: thread["line"].as_u64().map(|l| l as u32),
            text: said.join("\n"),
            url: https(&first["url"]),
        });
    }
    let reviews = pull["latestReviews"]["nodes"].as_array();
    for review in reviews.into_iter().flatten() {
        let said = visible(&text(&review["body"]));
        if review["state"] != "CHANGES_REQUESTED" || said.is_empty() {
            continue;
        }
        if !belongs(review) {
            outside += 1;
            continue;
        }
        remarks.push(PullRequestRemark {
            author: text(&review["author"]["login"]),
            path: None,
            line: None,
            text: said,
            url: https(&review["url"]),
        });
    }
    let state = match pull["state"].as_str() {
        Some("MERGED") => PullRequestState::Merged,
        Some("CLOSED") => PullRequestState::Closed,
        _ if pull["isDraft"] == true => PullRequestState::Draft,
        _ => PullRequestState::Open,
    };
    Some(PullRequest {
        number,
        url: https(&pull["url"]).unwrap_or(format!("https://{host}/{repo}/pull/{number}")),
        title: super::fix::plain(&text(&pull["title"])),
        repo: repo.into(),
        base: text(&pull["baseRefName"]),
        branch: text(&pull["headRefName"]),
        state,
        conflicts: pull["mergeable"] == "CONFLICTING",
        passed: checks.passed,
        pending: checks.pending,
        skipped: checks.skipped,
        unread: checks.unread,
        failed: checks.failed,
        review: match pull["reviewDecision"].as_str() {
            Some("APPROVED") => Some(PullRequestReview::Approved),
            Some("CHANGES_REQUESTED") => Some(PullRequestReview::ChangesRequested),
            Some("REVIEW_REQUIRED") => Some(PullRequestReview::Required),
            _ => None,
        },
        remarks,
        outside,
    })
}
