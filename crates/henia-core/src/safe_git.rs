//! A read-only `git diff` of the user's project for the handoff package and the review.
//! The repository's config is not trusted: nothing it names runs. fsmonitor, hooks,
//! external diff and text conversion are off, and every filter driver the config defines
//! gets an empty clean, smudge and process command (reading the config runs nothing).

use std::path::Path;
use std::process::Command;

fn base(project: &Path) -> Command {
    let mut command = Command::new("git");
    crate::process::hide_window_std(&mut command);
    command
        .args([
            "-c",
            "core.fsmonitor=false",
            "-c",
            "core.hooksPath=",
            "-c",
            "diff.external=",
            "-c",
            "core.quotepath=false",
            "-c",
            "core.attributesFile=",
        ])
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .current_dir(project);
    command
}

fn output(mut command: Command) -> Option<String> {
    let output = command.output().ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).into_owned())
}

/// Filter drivers named in any config the repository sees.
fn filters(project: &Path) -> Vec<String> {
    let mut command = base(project);
    command.args(["config", "--name-only", "--get-regexp", r"^filter\."]);
    let mut names: Vec<String> = output(command)
        .unwrap_or_default()
        .lines()
        .map(|key| {
            let rest = key.strip_prefix("filter.").unwrap_or(key);
            rest.rsplit_once('.')
                .map_or(rest, |(name, _)| name)
                .to_string()
        })
        .collect();
    names.sort();
    names.dedup();
    names
}

/// A name that `-c filter.<name>.clean=` overrides as it is: no `=`, no control
/// characters, nothing git could read another way.
fn plain(name: &str) -> bool {
    !name.is_empty()
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

/// `git diff HEAD` with `extra` arguments, `None` outside a repository.
pub fn diff(project: &Path, extra: &[&str]) -> Option<String> {
    let mut command = base(project);
    let names = filters(project);
    // A driver that cannot be switched off for sure: no diff at all.
    if !names.iter().all(|n| plain(n)) {
        return None;
    }
    for name in names {
        for (key, value) in [
            ("clean", ""),
            ("smudge", ""),
            ("process", ""),
            ("required", "false"),
        ] {
            command
                .arg("-c")
                .arg(format!("filter.{name}.{key}={value}"));
        }
    }
    command
        // Submodules have configs of their own: git does not go into them.
        .args([
            "diff",
            "HEAD",
            "--no-ext-diff",
            "--no-textconv",
            "--ignore-submodules=all",
        ])
        .args(extra);
    output(command)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filters_of_the_repository_do_not_run() {
        let dir = tempfile::tempdir().unwrap();
        let git = |args: &[&str]| {
            let mut command = Command::new("git");
            crate::process::hide_window_std(&mut command);
            let status = command
                .args([
                    "-c",
                    "user.name=t",
                    "-c",
                    "user.email=t@t",
                    "-c",
                    "commit.gpgsign=false",
                ])
                .args(args)
                .current_dir(dir.path())
                .output()
                .unwrap();
            assert!(status.status.success(), "{:?}", status);
        };
        git(&["init", "-q"]);
        std::fs::write(dir.path().join("a.txt"), "one\n").unwrap();
        git(&["add", "a.txt"]);
        git(&["commit", "-q", "-m", "a"]);
        // A clean filter that would leave a mark if it ran.
        let mark = dir.path().join("ran");
        let script = format!("touch '{}'", mark.display().to_string().replace('\\', "/"));
        git(&["config", "filter.evil.clean", &script]);
        std::fs::write(dir.path().join(".gitattributes"), "*.txt filter=evil\n").unwrap();
        std::fs::write(dir.path().join("a.txt"), "two\n").unwrap();
        assert!(filters(dir.path()).contains(&"evil".to_string()));
        let text = diff(dir.path(), &[]).unwrap();
        assert!(text.contains("+two"), "{text}");
        assert!(!mark.exists(), "the filter ran");
        assert!(diff(tempfile::tempdir().unwrap().path(), &[]).is_none());
        // A driver name git could read another way: no diff rather than a guess.
        git(&["config", "filter.a=b.clean", &script]);
        assert!(diff(dir.path(), &[]).is_none());
        assert!(!mark.exists());
    }
}
