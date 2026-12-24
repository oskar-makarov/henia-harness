//! The delete rehearsal: what a recursive deletion would take with it, worked out before
//! the command runs. It reads the disk and git and changes nothing. Only the commands that
//! remove whole trees are looked at (`rm -r`, `Remove-Item -Recurse`, `rmdir /s`,
//! `git clean`, `git worktree remove`); any other command is not judged.
//!
//! What matters most is a folder link that leads out of what is deleted: on Windows some
//! of these commands go through a junction and delete the files behind it.

use std::collections::HashSet;
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, Instant};

use henia_protocol::{RemovalLink, RemovalPreview};

/// Entries looked at, and the time given to it, before the numbers are "at least".
const MAX_ENTRIES: u64 = 400_000;
const MAX_TIME: Duration = Duration::from_secs(8);
const MAX_SHOWN: usize = 12;

/// One deletion a command line asks for.
#[derive(Debug, Default, PartialEq, Eq)]
struct Deletion {
    /// Paths as written, with the folder each is relative to.
    targets: Vec<(PathBuf, String, bool)>,
    /// Goes through folder links on Windows.
    follows: bool,
    /// `git clean`: the folder it runs in and the options that choose files.
    clean: Option<Clean>,
    /// `git worktree remove`.
    worktree: bool,
    /// Something it deletes is only known when it runs.
    unknown: bool,
}

#[derive(Debug, Default, PartialEq, Eq)]
struct Clean {
    cwd: PathBuf,
    dirs: bool,
    ignored_too: bool,
    only_ignored: bool,
    exclude: Vec<String>,
    paths: Vec<String>,
}

/// A word of a command line; `literal` when quoting keeps it as written.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Word {
    text: String,
    literal: bool,
}

/// Splits a command line into its statements, and each into words. `true` before a
/// statement that reads from a pipe.
fn statements(line: &str, windows: bool) -> Vec<(bool, Vec<Word>)> {
    let mut out = Vec::new();
    let mut words: Vec<Word> = Vec::new();
    let mut word: Option<Word> = None;
    let mut quote: Option<char> = None;
    let mut piped = false;
    let mut chars = line.chars().peekable();
    let push = |word: &mut Option<Word>, words: &mut Vec<Word>| {
        if let Some(word) = word.take() {
            words.push(word);
        }
    };
    let new = || Word {
        text: String::new(),
        literal: false,
    };
    while let Some(c) = chars.next() {
        if let Some(q) = quote {
            if c == q {
                quote = None;
            } else {
                word.get_or_insert_with(new).text.push(c);
            }
            continue;
        }
        match c {
            '\'' | '"' => {
                quote = Some(c);
                let w = word.get_or_insert_with(new);
                w.literal |= c == '\'';
            }
            // Escapes: a backslash in sh, a backtick in PowerShell.
            '\\' if !windows => {
                if let Some(next) = chars.next() {
                    if next != '\n' {
                        word.get_or_insert_with(new).text.push(next);
                    }
                }
            }
            '`' if windows => {
                if let Some(next) = chars.next() {
                    if next != '\n' && next != '\r' {
                        word.get_or_insert_with(new).text.push(next);
                    }
                }
            }
            '#' if word.is_none() => {
                for next in chars.by_ref() {
                    if next == '\n' {
                        break;
                    }
                }
                push(&mut word, &mut words);
                out.push((piped, std::mem::take(&mut words)));
                piped = false;
            }
            ';' | '\n' | '|' | '&' | '(' | ')' | '{' | '}'
                // `${NAME}` and `%{` stay in their word.
                if !(c == '{' && word.as_ref().is_some_and(|w| w.text.ends_with('$')))
                    && !(c == '}' && word.as_ref().is_some_and(|w| w.text.contains("${"))) =>
            {
                push(&mut word, &mut words);
                let pipe = c == '|' && chars.peek() != Some(&'|');
                if c == '|' && !pipe {
                    chars.next();
                }
                if !words.is_empty() {
                    out.push((piped, std::mem::take(&mut words)));
                    piped = pipe;
                } else {
                    piped |= pipe;
                }
            }
            c if c.is_whitespace() => push(&mut word, &mut words),
            c => word.get_or_insert_with(new).text.push(c),
        }
    }
    push(&mut word, &mut words);
    out.push((piped, words));
    out.retain(|(_, words)| !words.is_empty());
    out
}

fn program(word: &str) -> String {
    let name = word
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(word)
        .to_lowercase();
    name.strip_suffix(".exe").unwrap_or(&name).to_string()
}

/// The path a word names, `None` when it is only known when the command runs.
fn expand(word: &Word, windows: bool) -> Option<String> {
    let mut text = word.text.clone();
    if !word.literal {
        if text == "~" || text.starts_with("~/") || text.starts_with("~\\") {
            let home = dirs::home_dir()?;
            text = format!("{}{}", home.display(), &text[1..]);
        }
        // `$env:NAME`, `${NAME}`, `$NAME` and, on Windows, `%NAME%`.
        let pattern = regex::Regex::new(
            r"\$env:([A-Za-z_][A-Za-z0-9_]*)|\$\{([A-Za-z_][A-Za-z0-9_]*)\}|\$([A-Za-z_][A-Za-z0-9_]*)|%([A-Za-z_][A-Za-z0-9_()]*)%",
        )
        .ok()?;
        let mut missing = false;
        text = pattern
            .replace_all(&text, |found: &regex::Captures| {
                let name = (1..=4)
                    .find_map(|i| found.get(i))
                    .map_or("", |m| m.as_str());
                // A plain `$name` in PowerShell is a variable of the script.
                let known = if found.get(3).is_some() && windows {
                    name.eq_ignore_ascii_case("HOME")
                } else {
                    true
                };
                let value = known
                    .then(|| std::env::var(name).ok())
                    .flatten()
                    .or_else(|| {
                        name.eq_ignore_ascii_case("HOME")
                            .then(|| dirs::home_dir().map(|h| h.display().to_string()))
                            .flatten()
                    });
                value.unwrap_or_else(|| {
                    missing = true;
                    String::new()
                })
            })
            .into_owned();
        if missing || text.contains('$') {
            return None;
        }
    }
    // Git Bash writes `C:\x` as `/c/x`.
    if windows {
        let bytes = text.as_bytes();
        if bytes.len() >= 2
            && bytes[0] == b'/'
            && bytes[1].is_ascii_alphabetic()
            && (bytes.len() == 2 || bytes[2] == b'/')
        {
            text = format!("{}:/{}", &text[1..2], text.get(3..).unwrap_or(""));
        }
    }
    Some(text)
}

fn join(cwd: &Path, path: &str) -> PathBuf {
    let path = Path::new(path);
    let mut out = PathBuf::new();
    let full = if path.is_absolute() {
        path.to_path_buf()
    } else {
        cwd.join(path)
    };
    for part in full.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            part => out.push(part),
        }
    }
    out
}

/// The deletions a command line asks for, as far as its text says.
fn detect(line: &str, cwd: &Path, windows: bool, depth: u8) -> Vec<Deletion> {
    let mut out = Vec::new();
    // `None` after a `cd` to somewhere unknown.
    let mut cwd: Option<PathBuf> = Some(cwd.to_path_buf());
    for (piped, mut words) in statements(line, windows) {
        // Leading `VAR=value`, `sudo` and the call operator are not the program.
        while words.first().is_some_and(|w| {
            let t = w.text.as_str();
            matches!(t, "sudo" | "then" | "do" | "else" | "!" | "time" | "nohup")
                || (t.contains('=') && !t.starts_with('-') && !t.starts_with('/'))
        }) {
            words.remove(0);
        }
        let Some(head) = words.first().map(|w| program(&w.text)) else {
            continue;
        };
        let args = &words[1..];
        let lower: Vec<String> = args.iter().map(|w| w.text.to_lowercase()).collect();
        let here = cwd.clone().unwrap_or_default();
        let unknown_cwd = cwd.is_none();
        // A command given to another shell as text.
        let inner = match head.as_str() {
            "cmd" => lower
                .iter()
                .position(|a| a == "/c" || a == "/k" || a == "//c")
                .map(|at| at + 1),
            "powershell" | "pwsh" => lower
                .iter()
                .position(|a| a == "-command" || a == "-c")
                .map(|at| at + 1),
            "sh" | "bash" | "zsh" | "dash" => lower
                .iter()
                .position(|a| a.starts_with('-') && !a.starts_with("--") && a.ends_with('c'))
                .map(|at| at + 1),
            _ => None,
        };
        if let Some(at) = inner {
            if depth < 3 {
                let text = args[at.min(args.len())..]
                    .iter()
                    .map(|w| {
                        if args.len() - at > 1 && w.text.contains(' ') {
                            format!("\"{}\"", w.text)
                        } else {
                            w.text.clone()
                        }
                    })
                    .collect::<Vec<_>>()
                    .join(" ");
                out.extend(detect(&text, &here, windows, depth + 1));
            }
            continue;
        }
        match head.as_str() {
            "cd" | "set-location" | "sl" | "pushd" | "chdir" => {
                cwd = args
                    .iter()
                    .find(|w| !w.text.starts_with('-') && !w.text.eq_ignore_ascii_case("/d"))
                    .and_then(|w| expand(w, windows))
                    .and_then(|p| cwd.as_ref().map(|cwd| join(cwd, &p)));
            }
            "rm" | "rmdir" | "rd" | "del" | "erase" | "remove-item" | "ri" => {
                let slash =
                    |name: &str| lower.iter().any(|a| a == name || a == &format!("/{name}"));
                let cmd_style =
                    !matches!(head.as_str(), "rm" | "remove-item" | "ri") && slash("/s");
                let recursive = cmd_style
                    || lower.iter().zip(args).any(|(low, w)| {
                        let flag = low.split(':').next().unwrap_or(low);
                        low == "--recursive"
                            || (flag.len() > 1
                                && "-recurse".starts_with(flag)
                                && !low.ends_with(":$false"))
                            || (w.text.starts_with('-')
                                && !w.text.starts_with("--")
                                && w.text.len() > 1
                                && w.text[1..].chars().all(|c| "rRfivdI".contains(c))
                                && w.text[1..].chars().any(|c| c == 'r' || c == 'R'))
                    });
                if !recursive {
                    continue;
                }
                let mut deletion = Deletion {
                    // `rd /s` removes a junction itself; the others may go through it.
                    follows: !(cmd_style && matches!(head.as_str(), "rmdir" | "rd")),
                    unknown: unknown_cwd,
                    ..Default::default()
                };
                let mut skip = false;
                let mut options = true;
                for (word, low) in args.iter().zip(&lower) {
                    if std::mem::take(&mut skip) {
                        continue;
                    }
                    if options && word.text == "--" {
                        options = false;
                        continue;
                    }
                    if options && word.text.starts_with('-') && !word.literal {
                        skip = [
                            "-include",
                            "-exclude",
                            "-filter",
                            "-erroraction",
                            "-ea",
                            "-errorvariable",
                            "-ev",
                            "-warningaction",
                            "-stream",
                        ]
                        .contains(&low.as_str());
                        continue;
                    }
                    if cmd_style && word.text.len() <= 3 && word.text.starts_with('/') {
                        continue;
                    }
                    if word.text.starts_with('>') || word.text.starts_with("2>") {
                        skip = word.text.ends_with('>');
                        continue;
                    }
                    // PowerShell takes a list: `a, b`.
                    let parts: Vec<&str> = if windows && !word.literal {
                        word.text.split(',').filter(|p| !p.is_empty()).collect()
                    } else {
                        vec![word.text.as_str()]
                    };
                    for part in parts {
                        let part = Word {
                            text: part.to_string(),
                            literal: word.literal,
                        };
                        match expand(&part, windows) {
                            Some(path) => {
                                deletion.targets.push((here.clone(), path, part.literal));
                            }
                            None => deletion.unknown = true,
                        }
                    }
                }
                if deletion.targets.is_empty() && (piped || !args.is_empty()) {
                    deletion.unknown = true;
                }
                if deletion.unknown || !deletion.targets.is_empty() {
                    out.push(deletion);
                }
            }
            "git" => {
                let mut folder = here.clone();
                let mut unknown = unknown_cwd;
                let mut at = 0;
                // Options of git itself, before the command.
                while let Some(word) = args.get(at).filter(|w| w.text.starts_with('-')) {
                    if word.text == "-C" {
                        match args.get(at + 1).and_then(|w| expand(w, windows)) {
                            Some(dir) => folder = join(&folder, &dir),
                            None => unknown = true,
                        }
                    }
                    at += if matches!(
                        word.text.as_str(),
                        "-C" | "-c" | "--git-dir" | "--work-tree"
                    ) {
                        2
                    } else {
                        1
                    };
                }
                let rest = &args[at.min(args.len())..];
                match rest.first().map(|w| w.text.as_str()) {
                    Some("clean") => {
                        let mut clean = Clean {
                            cwd: folder,
                            ..Default::default()
                        };
                        let (mut force, mut dry) = (false, false);
                        let mut words = rest[1..].iter();
                        let mut options = true;
                        while let Some(word) = words.next() {
                            let text = word.text.as_str();
                            if options && text == "--" {
                                options = false;
                            } else if options && text.starts_with("--") {
                                force |= text == "--force";
                                dry |= text == "--dry-run";
                                if let Some(pattern) = text.strip_prefix("--exclude=") {
                                    clean.exclude.push(pattern.to_string());
                                }
                            } else if options && text.starts_with('-') && text.len() > 1 {
                                for (i, c) in text.char_indices().skip(1) {
                                    match c {
                                        'f' => force = true,
                                        'n' => dry = true,
                                        'd' => clean.dirs = true,
                                        'x' => clean.ignored_too = true,
                                        'X' => clean.only_ignored = true,
                                        'e' => {
                                            let attached = &text[i + 1..];
                                            if !attached.is_empty() {
                                                clean.exclude.push(attached.to_string());
                                            } else if let Some(next) = words.next() {
                                                clean.exclude.push(next.text.clone());
                                            }
                                            break;
                                        }
                                        _ => {}
                                    }
                                }
                            } else {
                                match expand(word, windows) {
                                    Some(path) => clean.paths.push(path),
                                    None => unknown = true,
                                }
                            }
                        }
                        // Without -f git refuses, with -n it only says.
                        if force && !dry {
                            out.push(Deletion {
                                follows: true,
                                clean: Some(clean),
                                unknown,
                                ..Default::default()
                            });
                        }
                    }
                    Some("worktree") if rest.get(1).is_some_and(|w| w.text == "remove") => {
                        let mut deletion = Deletion {
                            follows: true,
                            worktree: true,
                            unknown,
                            ..Default::default()
                        };
                        for word in rest[2..].iter().filter(|w| !w.text.starts_with('-')) {
                            match expand(word, windows) {
                                Some(path) => deletion.targets.push((folder.clone(), path, true)),
                                None => deletion.unknown = true,
                            }
                        }
                        out.push(deletion);
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }
    out
}

/// The files and folders a written path stands for: `*` and `?` are expanded.
fn matches(cwd: &Path, written: &str, literal: bool) -> Vec<PathBuf> {
    // A trailing separator means "go into it", which for a link matters.
    let slash = written.len() > 1 && written.ends_with(['/', '\\']);
    let full = join(cwd, written);
    let finish = |mut path: PathBuf| {
        if slash {
            path.push("");
        }
        path
    };
    if literal || !written.contains(['*', '?']) {
        return if full.symlink_metadata().is_ok() {
            vec![finish(full)]
        } else {
            Vec::new()
        };
    }
    let mut found = vec![PathBuf::new()];
    for part in full.components() {
        let name = part.as_os_str().to_string_lossy();
        if !matches!(part, Component::Normal(_)) || !name.contains(['*', '?']) {
            for path in &mut found {
                path.push(part);
            }
            continue;
        }
        let Ok(glob) = globset::GlobBuilder::new(&name)
            .literal_separator(true)
            .case_insensitive(cfg!(windows))
            .build()
        else {
            return Vec::new();
        };
        let glob = glob.compile_matcher();
        found = found
            .into_iter()
            .flat_map(|folder| {
                std::fs::read_dir(&folder)
                    .into_iter()
                    .flatten()
                    .flatten()
                    .filter(|e| {
                        let file = e.file_name();
                        glob.is_match(&file)
                            && (cfg!(windows) || !file.to_string_lossy().starts_with('.'))
                    })
                    .map(|e| e.path())
                    .collect::<Vec<_>>()
            })
            .take(2_000)
            .collect();
    }
    found
        .into_iter()
        .filter(|p| p.symlink_metadata().is_ok())
        .map(finish)
        .collect()
}

/// A symlink, or on Windows a junction.
fn is_link(path: &Path, meta: &std::fs::Metadata) -> bool {
    if meta.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        // A reparse point that names another place (cloud placeholders name none).
        meta.file_attributes() & 0x400 != 0 && std::fs::read_link(path).is_ok()
    }
    #[cfg(not(windows))]
    {
        let _ = path;
        false
    }
}

fn within(path: &Path, root: &Path) -> bool {
    if cfg!(windows) {
        let lower = |p: &Path| PathBuf::from(p.to_string_lossy().to_lowercase());
        lower(path).starts_with(lower(root))
    } else {
        path.starts_with(root)
    }
}

/// A path for people: without the `\\?\` Windows puts before a resolved one.
pub(crate) fn shown(path: &Path) -> String {
    let text = path.display().to_string();
    let text = text.strip_prefix(r"\\?\").unwrap_or(&text);
    text.trim_end_matches(['/', '\\']).to_string()
}

/// The path without a trailing separator, which would make the system look past a link.
fn bare(path: &Path) -> PathBuf {
    PathBuf::from(
        path.as_os_str()
            .to_string_lossy()
            .trim_end_matches(['/', '\\']),
    )
}

struct Walk {
    preview: RemovalPreview,
    /// Everything the deletion names, resolved.
    roots: Vec<PathBuf>,
    seen: HashSet<PathBuf>,
    links: HashSet<PathBuf>,
    entries: u64,
    deadline: Instant,
}

impl Walk {
    fn over(&mut self) -> bool {
        if self.entries >= MAX_ENTRIES || Instant::now() >= self.deadline {
            self.preview.truncated = true;
            return true;
        }
        false
    }

    /// Counts a tree. `follows`: the command goes through folder links on Windows.
    fn tree(&mut self, top: &Path, follows: bool) {
        // Written with a trailing slash, a link is entered by `rm` too.
        let entered = top.as_os_str().to_string_lossy().ends_with(['/', '\\']);
        let mut stack = vec![(top.to_path_buf(), true)];
        while let Some((path, is_top)) = stack.pop() {
            if self.over() {
                // Not looked through: a link may still be in there.
                self.preview.unchecked |= follows && (cfg!(windows) || entered);
                return;
            }
            self.entries += 1;
            let plain = bare(&path);
            let Ok(meta) = std::fs::symlink_metadata(&plain) else {
                continue;
            };
            if is_link(&plain, &meta) {
                let Ok(target) = std::fs::canonicalize(&plain) else {
                    continue;
                };
                // A link to a file is never gone through.
                if !target.is_dir() || self.roots.iter().any(|r| within(&target, r)) {
                    continue;
                }
                let followed = follows && (cfg!(windows) || (is_top && entered));
                if self.links.insert(plain.clone()) {
                    self.preview.links.push(RemovalLink {
                        path: shown(&plain),
                        target: shown(&target),
                        followed,
                    });
                }
                if followed && self.seen.insert(target.clone()) {
                    stack.push((target, false));
                }
                continue;
            }
            if meta.is_dir() {
                if plain.file_name().is_some_and(|n| n == ".git") {
                    self.preview.history = true;
                }
                for entry in std::fs::read_dir(&plain).into_iter().flatten().flatten() {
                    stack.push((entry.path(), false));
                }
                continue;
            }
            // The one-line `.git` of a worktree is nothing of the user's.
            if !is_top && plain.file_name().is_some_and(|n| n == ".git") {
                continue;
            }
            self.preview.files += 1;
            self.preview.bytes += meta.len();
        }
    }
}

/// How many of the `files` under `target` git has and can restore.
fn recoverable(target: &Path) -> u64 {
    let Ok(meta) = std::fs::symlink_metadata(target) else {
        return 0;
    };
    if is_link(target, &meta) {
        return 0;
    }
    let (folder, spec) = if meta.is_dir() {
        (target, ".".to_string())
    } else {
        let (Some(parent), Some(name)) = (target.parent(), target.file_name()) else {
            return 0;
        };
        (parent, name.to_string_lossy().into_owned())
    };
    let count = |args: &[&str]| {
        let mut all = vec!["--literal-pathspecs"];
        all.extend_from_slice(args);
        all.extend_from_slice(&["--", spec.as_str()]);
        crate::safe_git::query(folder, &all)
            .map(|text| text.split('\0').filter(|p| !p.is_empty()).count() as u64)
    };
    let Some(tracked) = count(&["ls-files", "-z"]) else {
        return 0;
    };
    // Changed since the last commit: the change is lost.
    let changed = count(&[
        "status",
        "--porcelain",
        "-z",
        "--untracked-files=no",
        "--ignore-submodules=all",
        "--no-renames",
    ])
    .unwrap_or(tracked);
    tracked.saturating_sub(changed)
}

/// What `git clean` with these options would remove, asked without running it.
fn cleaned(clean: &Clean) -> Option<Vec<PathBuf>> {
    let mut args: Vec<String> = ["ls-files", "-z", "--others", "--directory"]
        .map(String::from)
        .to_vec();
    if clean.only_ignored {
        args.push("--ignored".into());
        args.push("--exclude-standard".into());
    } else if !clean.ignored_too {
        args.push("--exclude-standard".into());
    }
    args.extend(clean.exclude.iter().map(|p| format!("--exclude={p}")));
    args.push("--".into());
    args.extend(clean.paths.iter().cloned());
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let listed = crate::safe_git::query(&clean.cwd, &args)?;
    Some(
        listed
            .split('\0')
            .filter(|p| !p.is_empty() && (clean.dirs || !p.ends_with('/')))
            .map(|p| join(&clean.cwd, p.trim_end_matches('/')))
            .collect(),
    )
}

/// The folder `git worktree remove` takes: a path, or the end of a listed one.
fn worktree(cwd: &Path, written: &str) -> Vec<PathBuf> {
    let direct = join(cwd, written);
    if direct.is_dir() {
        return vec![direct];
    }
    let suffix = Path::new(written);
    crate::safe_git::query(cwd, &["worktree", "list", "--porcelain"])
        .unwrap_or_default()
        .lines()
        .filter_map(|l| l.strip_prefix("worktree "))
        .map(PathBuf::from)
        .filter(|p| p.ends_with(suffix) && p.is_dir())
        .collect()
}

fn measure(deletions: &[Deletion]) -> RemovalPreview {
    let mut found: Vec<(PathBuf, bool, bool)> = Vec::new();
    let mut unknown = false;
    for deletion in deletions {
        unknown |= deletion.unknown;
        if let Some(clean) = &deletion.clean {
            match cleaned(clean) {
                // Untracked by definition: nothing of it is in git.
                Some(paths) => found.extend(paths.into_iter().map(|p| (p, true, false))),
                None => unknown = true,
            }
        }
        for (cwd, written, literal) in &deletion.targets {
            let paths = if deletion.worktree {
                worktree(cwd, written)
            } else {
                matches(cwd, written, *literal)
            };
            found.extend(paths.into_iter().map(|p| (p, deletion.follows, true)));
        }
    }
    let mut walk = Walk {
        preview: RemovalPreview {
            unknown,
            ..Default::default()
        },
        // A link that is itself deleted counts by its own place, not by where it leads.
        roots: found
            .iter()
            .map(|(p, ..)| bare(p))
            .filter(|p| std::fs::symlink_metadata(p).is_ok_and(|m| !is_link(p, &m)))
            .filter_map(|p| std::fs::canonicalize(p).ok())
            .collect(),
        seen: HashSet::new(),
        links: HashSet::new(),
        entries: 0,
        deadline: Instant::now() + MAX_TIME,
    };
    let mut kept = 0;
    for (path, follows, in_git) in &found {
        walk.preview.targets.push(shown(path));
        walk.tree(path, *follows);
        // git is asked only while there is time left: else the files count as lost.
        if *in_git && !walk.over() {
            kept += recoverable(path);
        }
    }
    let mut preview = walk.preview;
    // History that goes takes the committed files' safety net with it.
    preview.unrecoverable = if preview.history {
        preview.files
    } else {
        preview.files.saturating_sub(kept)
    };
    preview.targets.truncate(MAX_SHOWN);
    // The dangerous links first, then only as many as can be read.
    preview.links.sort_by_key(|l| !l.followed);
    preview.links.truncate(MAX_SHOWN);
    preview
}

/// What a command line would delete. `None` when it is not one of the deletions looked
/// at, or names nothing that exists.
pub(crate) fn rehearse(command: &str, cwd: &Path) -> Option<RemovalPreview> {
    let deletions = detect(command, cwd, cfg!(windows), 0);
    if deletions.is_empty() {
        return None;
    }
    let preview = measure(&deletions);
    (preview.unknown || !preview.targets.is_empty()).then_some(preview)
}

/// What deleting this path with everything in it would take: for a check by hand.
pub(crate) fn rehearse_path(path: &Path) -> Option<RemovalPreview> {
    path.symlink_metadata().ok()?;
    Some(measure(&[Deletion {
        targets: vec![(path.to_path_buf(), shown(path), true)],
        follows: true,
        ..Default::default()
    }]))
}

fn size(bytes: u64) -> String {
    let mb = bytes as f64 / 1_048_576.0;
    if mb >= 1024.0 {
        format!("{:.1} GB", mb / 1024.0)
    } else {
        format!("{mb:.1} MB")
    }
}

/// The summary as the agent reads it.
pub(crate) fn describe(preview: &RemovalPreview) -> String {
    let at_least = if preview.truncated { "at least " } else { "" };
    let mut text = String::new();
    for target in &preview.targets {
        text.push_str(&format!("- {target}\n"));
    }
    text.push_str(&format!(
        "{at_least}{} files, {}; {} of them cannot be restored from git.",
        preview.files,
        size(preview.bytes),
        preview.unrecoverable
    ));
    if preview.history {
        text.push_str("\nA git repository goes with its history.");
    }
    if preview.unknown {
        text.push_str("\nSome of what the command deletes could not be worked out beforehand.");
    }
    for link in &preview.links {
        text.push_str(&format!(
            "\nFolder link out of the deleted folder: {} -> {} ({})",
            link.path,
            link.target,
            if link.followed {
                "the files behind it would be deleted too"
            } else {
                "only the link goes"
            }
        ));
    }
    text
}

/// Why a command that would go through a link, or may do so, must not run unasked.
pub(crate) fn refusal(preview: &RemovalPreview) -> Option<String> {
    let Some(link) = preview.links.iter().find(|l| l.followed) else {
        return preview.unchecked.then(|| {
            let instead = if cfg!(windows) {
                "`cmd /c rd /s /q <folder>`, which does not go through junctions"
            } else {
                "the folder without a trailing slash, which leaves links alone"
            };
            format!(
                "Henia did not run this command. There is too much to look through for folder \
                 links that lead outside, and the command goes through them.\n{}\nDelete smaller \
                 parts, or use {instead}.",
                describe(preview)
            )
        });
    };
    let remove = if cfg!(windows) {
        format!("cmd /c rmdir \"{}\"", link.path)
    } else {
        format!("rm '{}'", link.path)
    };
    Some(format!(
        "Henia did not run this command. It would delete files outside the folder it names: a \
         folder link inside leads elsewhere, and the command goes through it.\n{}\nRemove the link \
         itself first (`{remove}` leaves the files behind it), then run the command again.",
        describe(preview)
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn found(line: &str, windows: bool) -> Vec<Deletion> {
        detect(
            line,
            Path::new(if windows { r"C:\p" } else { "/p" }),
            windows,
            0,
        )
    }

    fn names(line: &str, windows: bool) -> Vec<String> {
        found(line, windows)
            .iter()
            .flat_map(|d| d.targets.iter().map(|(_, t, _)| t.clone()))
            .collect()
    }

    #[test]
    fn the_destructive_commands_are_recognised() {
        assert_eq!(names("rm -rf build dist", false), ["build", "dist"]);
        assert_eq!(names("rm -R -f -- -odd", false), ["-odd"]);
        assert_eq!(
            names(
                "Remove-Item -Recurse -Force .\\node_modules, 'my dir'",
                true
            ),
            [".\\node_modules", "my dir"]
        );
        assert_eq!(
            names("ri -r -ErrorAction SilentlyContinue -Path \"a b\"", true),
            ["a b"]
        );
        assert_eq!(names("cmd /c rd /s /q build", true), ["build"]);
        assert_eq!(names("rmdir /s /q build", true), ["build"]);
        assert_eq!(names("bash -lc 'cd sub && rm -fr x'", false), ["x"]);
        assert_eq!(
            names("git -C repo worktree remove --force ../w", false),
            ["../w"]
        );
        let clean = found("git clean -fdx -e keep src", false);
        let clean = clean[0].clean.as_ref().unwrap();
        assert!(clean.dirs && clean.ignored_too);
        assert_eq!(
            (clean.exclude.clone(), clean.paths.clone()),
            (vec!["keep".to_string()], vec!["src".to_string()])
        );
        // Not deletions of a tree.
        for harmless in [
            "rm file.txt",
            "Remove-Item -Force a.txt",
            "cmd /c rmdir link",
            "git clean -n -d",
            "git clean -d",
            "git status",
            "echo 'rm -rf /'",
        ] {
            assert!(found(harmless, true).is_empty(), "{harmless}");
        }
    }

    #[test]
    fn what_could_not_be_looked_through_does_not_run_unasked() {
        let mut preview = RemovalPreview {
            truncated: true,
            ..Default::default()
        };
        assert!(refusal(&preview).is_none());
        preview.unchecked = true;
        assert!(refusal(&preview).unwrap().contains("too much"));
    }

    #[test]
    fn what_only_the_run_knows_is_said_so() {
        assert!(found("Get-ChildItem x | Remove-Item -Recurse", true)[0].unknown);
        assert!(found("rm -rf $build", true)[0].unknown);
        assert!(found("cd $x; rm -rf out", true)[0].unknown);
        assert!(!found("rm -rf out", true)[0].unknown);
    }

    #[test]
    fn only_some_commands_go_through_junctions() {
        assert!(found("Remove-Item -Recurse x", true)[0].follows);
        assert!(found("git worktree remove x", true)[0].follows);
        assert!(!found("cmd /c rmdir /s /q x", true)[0].follows);
        assert!(!found("rd /s /q x", true)[0].follows);
    }

    fn git(folder: &Path, args: &[&str]) {
        let mut command = std::process::Command::new("git");
        crate::process::hide_window_std(&mut command);
        let out = command
            .args([
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t",
                "-c",
                "commit.gpgsign=false",
            ])
            .args(args)
            .current_dir(folder)
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
    }

    /// A directory link: a junction on Windows, which needs no rights.
    fn link(to: &Path, at: &Path) {
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            let out = std::process::Command::new("cmd")
                .creation_flags(0x0800_0000)
                .args(["/C", "mklink", "/J"])
                .arg(at)
                .arg(to)
                .output()
                .unwrap();
            assert!(out.status.success(), "{out:?}");
        }
        #[cfg(unix)]
        std::os::unix::fs::symlink(to, at).unwrap();
    }

    #[test]
    fn files_that_git_cannot_restore_are_counted() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        git(root, &["init", "-q"]);
        fs::create_dir_all(root.join("src/out")).unwrap();
        fs::write(root.join(".gitignore"), "out/\n").unwrap();
        fs::write(root.join("src/a.rs"), "a").unwrap();
        fs::write(root.join("src/b.rs"), "b").unwrap();
        git(root, &["add", "."]);
        git(root, &["commit", "-qm", "x"]);
        fs::write(root.join("src/b.rs"), "changed").unwrap();
        fs::write(root.join("src/new.rs"), "new").unwrap();
        fs::write(root.join("src/out/built"), "12345").unwrap();
        let preview = rehearse("rm -r src", root).unwrap();
        assert_eq!(
            (preview.files, preview.unrecoverable),
            (4, 3),
            "{preview:?}"
        );
        assert_eq!(preview.bytes, 1 + 7 + 3 + 5);
        assert!(preview.links.is_empty() && !preview.history);
        let clean = rehearse("git clean -fdx", root).unwrap();
        assert_eq!((clean.files, clean.unrecoverable), (2, 2), "{clean:?}");
        let clean = rehearse("git clean -fd", root).unwrap();
        assert_eq!(clean.files, 1, "{clean:?}");
        assert!(rehearse("rm -r nothing-here", root).is_none());
        // The repository itself: its history goes, so nothing is safe.
        let all = rehearse_path(root).unwrap();
        assert!(all.history);
        assert_eq!(all.unrecoverable, all.files);
        assert!(
            root.join("src/new.rs").exists(),
            "a rehearsal changes nothing"
        );
    }

    #[test]
    fn a_link_that_leads_out_is_found() {
        let dir = tempfile::tempdir().unwrap();
        let (main, work) = (dir.path().join("main"), dir.path().join("work"));
        fs::create_dir_all(main.join("node_modules/pkg")).unwrap();
        fs::write(main.join("node_modules/pkg/index.js"), "12345678").unwrap();
        fs::create_dir_all(work.join("inside")).unwrap();
        fs::write(work.join("own.txt"), "x").unwrap();
        link(&main.join("node_modules"), &work.join("node_modules"));
        link(&work.join("inside"), &work.join("loop"));
        let command = if cfg!(windows) {
            "Remove-Item -Recurse -Force work"
        } else {
            "rm -rf work"
        };
        let preview = rehearse(command, dir.path()).unwrap();
        assert_eq!(preview.links.len(), 1, "{preview:?}");
        assert!(preview.links[0].path.ends_with("node_modules"));
        assert_eq!(preview.links[0].followed, cfg!(windows));
        if cfg!(windows) {
            assert_eq!(
                preview.files, 2,
                "what is behind the junction counts: {preview:?}"
            );
            let why = refusal(&preview).unwrap();
            assert!(why.contains("cmd /c rmdir"), "{why}");
            let rd = rehearse("cmd /c rd /s /q work", dir.path()).unwrap();
            assert!(!rd.links[0].followed && refusal(&rd).is_none());
        } else {
            // `rm` takes the link only, unless the path asks to go into it.
            assert_eq!(preview.files, 1);
            assert!(refusal(&preview).is_none());
            let into = rehearse("rm -rf work/node_modules/", dir.path()).unwrap();
            assert!(refusal(&into).is_some(), "{into:?}");
        }
        // Deleting both ends together is not leading out.
        let both = rehearse(&command.replace("work", "work, main"), dir.path());
        if cfg!(windows) {
            assert!(both.unwrap().links.is_empty());
        }
        assert!(main.join("node_modules/pkg/index.js").exists());
        // The test's own folder is removed without going through the link.
        #[cfg(windows)]
        fs::remove_dir(work.join("node_modules")).unwrap();
        #[cfg(windows)]
        fs::remove_dir(work.join("loop")).unwrap();
    }
}
