use super::*;
use henia_protocol::{EvidenceSource, TurnEnd};

fn write(root: &Path, rel: &str, text: &str) {
    let path = root.join(rel);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

fn git(root: &Path, args: &[&str]) {
    let mut command = std::process::Command::new("git");
    crate::process::hide_window_std(&mut command);
    let out = command.args(args).current_dir(root).output().unwrap();
    assert!(
        out.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

fn repo() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    git(dir.path(), &["init", "-q", "-b", "main"]);
    git(dir.path(), &["config", "user.email", "t@t"]);
    git(dir.path(), &["config", "user.name", "t"]);
    git(dir.path(), &["config", "core.autocrlf", "false"]);
    write(dir.path(), "a.txt", "one\ntwo\n");
    write(dir.path(), "b.txt", "b\n");
    commit(dir.path());
    dir
}

fn commit(root: &Path) {
    git(root, &["add", "-A"]);
    git(root, &["commit", "-qm", "x"]);
}

fn tree(root: &Path) -> Tree {
    Tree::read(root, &BTreeSet::new())
}

fn has_moved(root: &Path, tree: &Tree) -> bool {
    moved(root, &[tree])[0]
}

fn listed(files: &[EvidenceFile]) -> Vec<(&str, EvidenceFileStatus, Option<u32>, Option<u32>)> {
    files
        .iter()
        .map(|f| (f.path.as_str(), f.status, f.added, f.removed))
        .collect()
}

use EvidenceFileStatus::{Added, Deleted, Modified};

#[test]
fn a_state_holds_until_any_file_changes_and_through_a_commit() {
    let dir = repo();
    let root = dir.path();
    write(root, "a.txt", "one\n2\n");
    write(root, "new.txt", "n\n");
    let state = tree(root);
    assert!(!has_moved(root, &state));
    // The same files, committed: nothing changed for a check.
    commit(root);
    assert!(!has_moved(root, &state));
    // A file the turn did not touch counts as well.
    write(root, "b.txt", "other\n");
    assert!(has_moved(root, &state));
    write(root, "b.txt", "b\n");
    assert!(!has_moved(root, &state));
    // So does a change that is committed at once, and a new file.
    write(root, "a.txt", "three\n");
    commit(root);
    assert!(has_moved(root, &state));
    let state = tree(root);
    write(root, "later.txt", "");
    assert!(has_moved(root, &state));
    std::fs::remove_file(root.join("later.txt")).unwrap();
    // Henia's own files do not.
    write(root, ".henia/x.json", "{}");
    assert!(!has_moved(root, &state));
    std::fs::remove_file(root.join("a.txt")).unwrap();
    assert!(has_moved(root, &state));
}

/// The look at the files before a check came late and saw an edit made while it ran: the
/// file is left out, and the check holds no longer.
#[test]
fn an_edit_during_a_check_is_never_covered_by_it() {
    let dir = repo();
    let root = dir.path();
    // A changed file, and one the edit made.
    write(root, "a.txt", "edited meanwhile\n");
    write(root, "new.txt", "n\n");
    for path in ["a.txt", "new.txt"] {
        let mut late = tree(root);
        assert!(!has_moved(root, &late));
        late.forget(path);
        assert!(has_moved(root, &late), "{path}");
    }
    // An agent that writes past Henia: only the time of the file tells.
    let changed = std::fs::metadata(root.join("a.txt"))
        .unwrap()
        .modified()
        .unwrap();
    let changed = changed
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64;
    let mut in_time = tree(root);
    in_time.forget_later(root, changed + 60_000);
    assert!(!has_moved(root, &in_time));
    let mut late = tree(root);
    late.forget_later(root, changed - 1);
    assert!(has_moved(root, &late));
}

#[test]
fn a_state_survives_storage_and_a_lost_commit_ends_it() {
    let dir = repo();
    write(dir.path(), "a.txt", "x");
    let state = tree(dir.path());
    let kept: Tree =
        serde_json::from_str(&serde_json::to_string(&state.clone().compact()).unwrap()).unwrap();
    assert!(!has_moved(dir.path(), &kept));
    let lost = Tree {
        head: Some("1".repeat(40)),
        ..state
    };
    assert!(has_moved(dir.path(), &lost));
}

#[test]
fn what_a_check_makes_itself_does_not_outdate_it() {
    let dir = repo();
    let root = dir.path();
    write(root, "Cargo.lock", "1");
    commit(root);
    let before = tree(root);
    write(root, "coverage/report.txt", "r");
    write(root, "Cargo.lock", "2");
    let none = BTreeSet::new();
    let state = before.clone().after_check(&tree(root), &none);
    assert!(!has_moved(root, &state));
    // Run again, it writes the same report anew.
    let again = tree(root);
    write(root, "coverage/report.txt", "r2");
    assert!(!has_moved(
        root,
        &again.clone().after_check(&tree(root), &none)
    ));
    // A new file of the agent's is no report.
    let own = BTreeSet::from(["coverage/report.txt".to_string()]);
    assert!(has_moved(root, &again.after_check(&tree(root), &own)));
    // A tracked file changed meanwhile was not what the check saw.
    write(root, "a.txt", "changed");
    let state = before.after_check(&tree(root), &none);
    assert!(has_moved(root, &state));
}

#[test]
fn the_changes_of_a_turn_by_any_tool_committed_or_not() {
    let dir = repo();
    let root = dir.path();
    // Changed before the turn: its lines are not the turn's.
    write(root, "a.txt", "one\ntwo\nmine\n");
    write(root, "draft.txt", "1\n2\n");
    let start = start(root);
    let none = BTreeMap::new();
    assert!(changes(root, &start, &none).is_empty());

    write(root, "a.txt", "one\ntwo\nmine\nagent\n");
    write(root, "c.txt", "1\n2\n3\n");
    let expected = [
        ("a.txt", Modified, Some(1), Some(0)),
        ("c.txt", Added, Some(3), Some(0)),
    ];
    assert_eq!(listed(&changes(root, &start, &none)), expected);
    // Committed in the same turn, with a file changed by a shell command.
    std::fs::remove_file(root.join("b.txt")).unwrap();
    commit(root);
    assert_eq!(
        listed(&changes(root, &start, &none)),
        [
            expected[0],
            ("b.txt", Deleted, Some(0), Some(1)),
            expected[1]
        ],
        "the draft left alone is not the turn's"
    );
}

#[test]
fn another_branch_is_not_the_work_of_the_turn() {
    let dir = repo();
    let root = dir.path();
    git(root, &["checkout", "-qb", "side"]);
    write(root, "side.txt", "s\n");
    commit(root);
    git(root, &["checkout", "-q", "main"]);
    write(root, "main.txt", "m\n");
    commit(root);
    let start = start(root);
    git(root, &["checkout", "-q", "side"]);
    write(root, "a.txt", "one\n");
    assert_eq!(
        listed(&changes(root, &start, &BTreeMap::new())),
        [("a.txt", Modified, Some(0), Some(1))]
    );
}

#[test]
fn a_project_in_a_folder_of_the_repository() {
    let dir = repo();
    write(dir.path(), "app/x.txt", "1\n");
    commit(dir.path());
    let root = dir.path().join("app");
    let start = start(&root);
    write(dir.path(), "a.txt", "outside\n");
    write(&root, "x.txt", "2\n");
    assert_eq!(
        listed(&changes(&root, &start, &BTreeMap::new())),
        [("x.txt", Modified, Some(1), Some(1))]
    );
}

#[test]
fn outside_git_the_edits_of_tools_are_known() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    write(root, "a.txt", "1\n");
    write(root, "same.txt", "1\n");
    let start = start(root);
    let edited = BTreeMap::from([
        ("a.txt".to_string(), before(&root.join("a.txt"))),
        ("new.txt".to_string(), before(&root.join("new.txt"))),
        ("part.txt".to_string(), Before::Unknown),
        ("same.txt".to_string(), before(&root.join("same.txt"))),
    ]);
    write(root, "a.txt", "1\n2\n");
    write(root, "new.txt", "n\n");
    write(root, "part.txt", "p\n");
    assert_eq!(
        listed(&changes(root, &start, &edited)),
        [
            ("a.txt", Modified, Some(1), Some(0)),
            ("new.txt", Added, Some(1), Some(0)),
            ("part.txt", Modified, None, None),
        ]
    );
}

fn check(kind: EvidenceKind, name: &str, result: EvidenceResult, stale: bool) -> EvidenceCheck {
    EvidenceCheck {
        kind,
        name: name.into(),
        cwd: String::new(),
        source: EvidenceSource::Tool,
        result,
        exit_code: None,
        timed_out: false,
        count: None,
        at: 1,
        duration_ms: 1,
        stale,
        runs: 1,
    }
}

fn wanted(command: &str) -> Vec<Wanted> {
    vec![Wanted {
        command: command.into(),
        cwd: String::new(),
    }]
}

#[test]
fn the_outcome_never_says_more_than_was_seen() {
    use EvidenceKind::{Layout, Lint, Test};
    use EvidenceResult::{Changed, Failed, Passed};
    let test = |result, stale| check(Test, "npm test", result, stale);
    let outcome = |checks: &[EvidenceCheck], wanted: &[Wanted]| judge(checks, wanted, vec![]).1;
    let npm = wanted("npm test");
    assert_eq!(outcome(&[], &npm), EvidenceOutcome::Unverified);
    assert_eq!(outcome(&[], &[]), EvidenceOutcome::Unverified);
    assert_eq!(
        outcome(&[test(Passed, false)], &npm),
        EvidenceOutcome::Passed
    );
    assert_eq!(
        outcome(&[test(Passed, false)], &[]),
        EvidenceOutcome::Passed
    );
    assert_eq!(
        outcome(&[test(Failed, false)], &npm),
        EvidenceOutcome::Failed
    );
    assert_eq!(outcome(&[test(Passed, true)], &npm), EvidenceOutcome::Stale);
    assert_eq!(outcome(&[test(Failed, true)], &npm), EvidenceOutcome::Stale);
    // A lint alone, or another command than the project's own, is a part.
    let lint = check(Lint, "npm run lint", Passed, false);
    assert_eq!(
        outcome(std::slice::from_ref(&lint), &[]),
        EvidenceOutcome::Partial
    );
    let one = check(Test, "npx vitest run a.test.ts", Passed, false);
    assert_eq!(
        outcome(std::slice::from_ref(&one), &npm),
        EvidenceOutcome::Partial
    );
    // The project's checks on the final files make earlier runs of others irrelevant.
    let early = EvidenceCheck { stale: true, ..one };
    let both = [early.clone(), test(Passed, false)];
    assert_eq!(outcome(&both, &npm), EvidenceOutcome::Passed);
    assert_eq!(outcome(&[early, lint], &[]), EvidenceOutcome::Partial);
    // A look at the screen does not stand for the tests.
    let layout = check(Layout, "", Passed, false);
    assert_eq!(outcome(&[layout], &npm), EvidenceOutcome::Unverified);
    let visual = check(EvidenceKind::Visual, "", Changed, false);
    assert_eq!(
        outcome(&[visual, test(Passed, false)], &npm),
        EvidenceOutcome::Passed
    );
}

#[test]
fn what_was_not_verified_is_named() {
    let kinds = |gaps: &[EvidenceGap]| -> Vec<(EvidenceGapKind, Option<String>)> {
        gaps.iter().map(|g| (g.kind, g.name.clone())).collect()
    };
    let (gaps, _) = judge(&[], &wanted("npm test"), vec![]);
    assert_eq!(
        kinds(&gaps),
        [(EvidenceGapKind::NotRun, Some("npm test".into()))]
    );
    let (gaps, _) = judge(&[], &[], vec![]);
    assert_eq!(kinds(&gaps), [(EvidenceGapKind::NoChecks, None)]);
    let hidden = EvidenceGap {
        kind: EvidenceGapKind::ExitHidden,
        name: Some("npm test | tail".into()),
    };
    let (gaps, outcome) = judge(&[], &[], vec![hidden.clone()]);
    assert_eq!(kinds(&gaps).len(), 1);
    assert_eq!(outcome, EvidenceOutcome::Unverified);
    let green = check(
        EvidenceKind::Test,
        "npm test",
        EvidenceResult::Passed,
        false,
    );
    let (gaps, outcome) = judge(&[green], &wanted("npm test"), vec![hidden]);
    assert_eq!((gaps.len(), outcome), (0, EvidenceOutcome::Passed));
}

#[test]
fn the_last_run_of_a_check_counts() {
    use EvidenceResult::{Failed, Passed};
    let red = check(EvidenceKind::Test, "npm test", Failed, true);
    let green = check(EvidenceKind::Test, "npm test", Passed, false);
    let elsewhere = EvidenceCheck {
        cwd: "app".into(),
        ..red.clone()
    };
    let runs = last_runs(vec![red.clone(), elsewhere, red, green]);
    assert_eq!(runs.len(), 2);
    assert_eq!((runs[0].cwd.as_str(), runs[0].runs), ("app", 1));
    assert_eq!((runs[1].result, runs[1].runs), (Passed, 3));
}

#[test]
fn no_folder_of_this_computer_and_no_credential_leaves() {
    let root = if cfg!(windows) {
        PathBuf::from(r"C:\Work\My App")
    } else {
        PathBuf::from("/srv/work/My App")
    };
    let shown = root.display().to_string();
    let clean = |text: &str| clean(text, &root);
    assert_eq!(
        clean(&format!("see {shown}{}src", std::path::MAIN_SEPARATOR)),
        format!("see .{}src", std::path::MAIN_SEPARATOR)
    );
    if cfg!(windows) {
        assert_eq!(clean("cat c:/work/my app/x.ts"), "cat ./x.ts");
        assert_eq!(clean("cat /c/Work/My App/x.ts"), "cat ./x.ts");
    }
    assert_eq!(clean(r"type D:\Secret\Client\a.txt"), "type .../a.txt");
    assert_eq!(clean("cat '/home/anna/My Files/a.txt'"), "cat '.../a.txt'");
    assert_eq!(clean("cat /home/anna/a.txt;"), "cat .../a.txt;");
    assert_eq!(
        clean("open https://x.dev/home/anna"),
        "open https://x.dev/home/anna"
    );
    assert_eq!(
        clean("fix src/a.ts and /api/users"),
        "fix src/a.ts and /api/users"
    );
    assert_eq!(clean("npm test --token abc123"), "npm test --token ***");
    assert_eq!(clean("API_KEY=abc123 run"), "API_KEY=*** run");
    assert_eq!(clean("use ghp_abcdefghijklmnopqrstuvwxyz0123"), "use ***");
    assert_eq!(clean("the token expires"), "the token expires");
    let line = format!("cd \"{shown}\" && KEY=1 npm test");
    assert_eq!(
        command_name(&line, &root, &root),
        ("npm test".to_string(), String::new())
    );
    assert_eq!(
        command_name("cd apps/ui; npm test", &root, &root),
        ("npm test".to_string(), "apps/ui".to_string())
    );
}

#[test]
fn records_go_with_their_session() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("h.db");
    let record = |id: &str, session: &str| TaskEvidence {
        id: id.into(),
        session_id: session.into(),
        message_id: None,
        request: "r".into(),
        at: 1,
        ended: TurnEnd::Finished,
        outcome: EvidenceOutcome::Unverified,
        files: vec![],
        files_total: 0,
        checks: vec![],
        gaps: vec![],
        shots: vec![],
        engines: vec![],
        cost: None,
        branch: None,
        commit: None,
        uncommitted: true,
        state: "s".into(),
        changed_since: Some(false),
        reviews: Vec::new(),
    };
    let store = Store::open(&path).unwrap();
    store
        .save_evidence(&record("1", "s"), Tree::default())
        .unwrap();
    store
        .save_evidence(&record("2", "s"), Tree::default())
        .unwrap();
    let ids = |store: &Store| -> Vec<String> {
        let all = store.evidence("s").unwrap();
        all.into_iter().map(|(e, _)| e.id).collect()
    };
    assert_eq!(ids(&store), ["2", "1"]);
    store.purge_session("s").unwrap();
    assert!(ids(&store).is_empty());
    store
        .save_evidence(&record("3", "s"), Tree::default())
        .unwrap();
    assert!(ids(&store).is_empty(), "a late write of a deleted session");
    // What an older Henia left of a deleted session goes at the next start.
    store
        .save_evidence(&record("4", "gone"), Tree::default())
        .unwrap();
    drop(store);
    let store = Store::open(&path).unwrap();
    assert!(store.evidence("gone").unwrap().is_empty());
}
