//! File tools: read, write, edit, list, glob, grep.

use std::fs;
use std::path::Path;

use globset::GlobBuilder;
use henia_protocol::ToolResult;
use ignore::WalkBuilder;
use regex::RegexBuilder;
use serde::Deserialize;
use serde_json::{json, Value};
use similar::TextDiff;

use super::{parse, resolve, Tool, ToolCtx, ToolFuture, ToolKind};

const MAX_READ_LINES: usize = 2000;
const MAX_READ_BYTES: usize = 200_000;
const MAX_ENTRIES: usize = 500;
const MAX_MATCHES: usize = 200;
const MAX_GREP_FILE_BYTES: u64 = 2_000_000;

/// A tool backed by a plain function that runs on the blocking thread pool.
pub struct FsTool {
    name: &'static str,
    description: &'static str,
    parameters: fn() -> Value,
    kind: ToolKind,
    run: fn(&Path, Value) -> Result<ToolResult, String>,
}

impl Tool for FsTool {
    fn name(&self) -> &str {
        self.name
    }

    fn description(&self) -> &str {
        self.description
    }

    fn parameters(&self) -> Value {
        (self.parameters)()
    }

    fn kind(&self) -> ToolKind {
        self.kind
    }

    fn call<'a>(&'a self, ctx: &'a ToolCtx, args: Value) -> ToolFuture<'a> {
        let root = ctx.root.clone();
        let run = self.run;
        Box::pin(async move {
            tokio::task::spawn_blocking(move || run(&root, args))
                .await
                .unwrap_or_else(|e| Err(format!("The tool failed unexpectedly: {e}")))
        })
    }
}

pub fn tools() -> Vec<FsTool> {
    vec![
        FsTool {
            name: "read_file",
            description: "Read a text file. Paths are relative to the project folder. \
                          Long files are cut off, use offset and limit to read further.",
            parameters: || {
                json!({
                    "type": "object",
                    "properties": {
                        "path": { "type": "string" },
                        "offset": { "type": "integer", "description": "First line to read, starting at 1" },
                        "limit": { "type": "integer", "description": "Number of lines to read" }
                    },
                    "required": ["path"]
                })
            },
            kind: ToolKind::Read,
            run: read_file,
        },
        FsTool {
            name: "write_file",
            description: "Create a file or replace its whole content. Missing folders are created.",
            parameters: || {
                json!({
                    "type": "object",
                    "properties": {
                        "path": { "type": "string" },
                        "content": { "type": "string" }
                    },
                    "required": ["path", "content"]
                })
            },
            kind: ToolKind::Edit,
            run: write_file,
        },
        FsTool {
            name: "edit_file",
            description:
                "Replace an exact piece of text in a file. old_string must match the file \
                          exactly and occur once, unless replace_all is true.",
            parameters: || {
                json!({
                    "type": "object",
                    "properties": {
                        "path": { "type": "string" },
                        "old_string": { "type": "string" },
                        "new_string": { "type": "string" },
                        "replace_all": { "type": "boolean" }
                    },
                    "required": ["path", "old_string", "new_string"]
                })
            },
            kind: ToolKind::Edit,
            run: edit_file,
        },
        FsTool {
            name: "list_dir",
            description: "List the entries of a folder. Folders end with a slash.",
            parameters: || {
                json!({
                    "type": "object",
                    "properties": { "path": { "type": "string", "description": "Defaults to the project folder" } }
                })
            },
            kind: ToolKind::Read,
            run: list_dir,
        },
        FsTool {
            name: "glob",
            description: "Find files by glob pattern, for example **/*.rs or src/*.ts. \
                          Files ignored by git are skipped.",
            parameters: || {
                json!({
                    "type": "object",
                    "properties": {
                        "pattern": { "type": "string" },
                        "path": { "type": "string", "description": "Folder to search, defaults to the project folder" }
                    },
                    "required": ["pattern"]
                })
            },
            kind: ToolKind::Read,
            run: glob,
        },
        FsTool {
            name: "grep",
            description:
                "Search file contents with a regular expression. Returns path:line: text. \
                          Files ignored by git are skipped.",
            parameters: || {
                json!({
                    "type": "object",
                    "properties": {
                        "pattern": { "type": "string", "description": "Regular expression" },
                        "path": { "type": "string", "description": "File or folder to search, defaults to the project folder" },
                        "glob": { "type": "string", "description": "Only search files matching this glob" },
                        "ignore_case": { "type": "boolean" }
                    },
                    "required": ["pattern"]
                })
            },
            kind: ToolKind::Read,
            run: grep,
        },
    ]
}

fn read_file(root: &Path, args: Value) -> Result<ToolResult, String> {
    #[derive(Deserialize)]
    struct Args {
        path: String,
        offset: Option<usize>,
        limit: Option<usize>,
    }
    let args: Args = parse(args)?;
    let text = read_text(root, &args.path)?;
    let lines: Vec<&str> = text.split_inclusive('\n').collect();
    let start = args.offset.unwrap_or(1).max(1) - 1;
    let end = start
        .saturating_add(args.limit.unwrap_or(MAX_READ_LINES))
        .min(lines.len());
    let mut out = String::new();
    let mut shown = start;
    for line in lines.get(start..end).unwrap_or_default() {
        if out.len() + line.len() > MAX_READ_BYTES {
            break;
        }
        out.push_str(line);
        shown += 1;
    }
    if start > 0 || shown < lines.len() {
        out.push_str(&format!(
            "\n[Lines {}-{} of {}. Pass offset to read further.]",
            start + 1,
            shown,
            lines.len()
        ));
    }
    let resolved = resolve(root, &args.path).0;
    Ok(super::file_view(
        &display(root, &resolved),
        henia_protocol::FileAction::Read,
        text.len() as u64,
        Some(&text),
        None,
        out,
    ))
}

fn write_file(root: &Path, args: Value) -> Result<ToolResult, String> {
    #[derive(Deserialize)]
    struct Args {
        path: String,
        content: String,
    }
    let args: Args = parse(args)?;
    let path = resolve(root, &args.path).0;
    let existed = path.exists();
    let old = if existed {
        read_text(root, &args.path)?
    } else {
        String::new()
    };
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("Cannot create the folder for {}: {e}", args.path))?;
    }
    fs::write(&path, &args.content).map_err(|e| format!("Cannot write {}: {e}", args.path))?;
    let ToolResult::Diff { path: name, diff } = diff(root, &path, &old, &args.content) else {
        unreachable!()
    };
    let (action, verb) = if existed {
        (henia_protocol::FileAction::Overwritten, "Updated")
    } else {
        (henia_protocol::FileAction::Created, "Created")
    };
    let text = format!("{verb} {name}\n{diff}");
    Ok(super::file_view(
        &name,
        action,
        args.content.len() as u64,
        Some(&args.content),
        Some(diff),
        text,
    ))
}

fn edit_file(root: &Path, args: Value) -> Result<ToolResult, String> {
    #[derive(Deserialize)]
    struct Args {
        path: String,
        old_string: String,
        new_string: String,
        replace_all: Option<bool>,
    }
    let args: Args = parse(args)?;
    let path = resolve(root, &args.path).0;
    let old = read_text_exact(root, &args.path)?;
    let (mut find, mut replace) = (args.old_string, args.new_string);
    if find.is_empty() {
        return Err("old_string is empty. Use write_file to create a file.".into());
    }
    // The model writes LF. If the file uses CRLF, match against that.
    if !old.contains(&find) && old.contains("\r\n") {
        find = find.replace("\r\n", "\n").replace('\n', "\r\n");
        replace = replace.replace("\r\n", "\n").replace('\n', "\r\n");
    }
    if find == replace {
        return Err("old_string and new_string are the same.".into());
    }
    let count = old.matches(&find).count();
    let new = match (count, args.replace_all.unwrap_or(false)) {
        (0, _) => {
            return Err(format!(
                "old_string was not found in {}. Read the file again and copy the text exactly.",
                args.path
            ))
        }
        (1, _) | (_, true) => old.replace(&find, &replace),
        (n, false) => {
            return Err(format!(
                "old_string occurs {n} times in {}. Add surrounding lines to make it unique, or set replace_all.",
                args.path
            ))
        }
    };
    fs::write(&path, &new).map_err(|e| format!("Cannot write {}: {e}", args.path))?;
    Ok(diff(root, &path, &old, &new))
}

fn list_dir(root: &Path, args: Value) -> Result<ToolResult, String> {
    #[derive(Deserialize)]
    struct Args {
        path: Option<String>,
    }
    let args: Args = parse(args)?;
    let given = args.path.unwrap_or_else(|| ".".into());
    let dir = resolve(root, &given).0;
    let entries = fs::read_dir(&dir).map_err(|e| format!("Cannot list {given}: {e}"))?;
    let mut names: Vec<String> = entries
        .flatten()
        .map(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            match entry.file_type() {
                Ok(kind) if kind.is_dir() => name + "/",
                _ => name,
            }
        })
        .collect();
    names.sort();
    Ok(ToolResult::Text {
        text: capped(names, MAX_ENTRIES, "The folder is empty."),
    })
}

fn glob(root: &Path, args: Value) -> Result<ToolResult, String> {
    #[derive(Deserialize)]
    struct Args {
        pattern: String,
        path: Option<String>,
    }
    let args: Args = parse(args)?;
    let base = resolve(root, args.path.as_deref().unwrap_or(".")).0;
    let matcher = matcher(&args.pattern)?;
    let mut found: Vec<String> = walk(&base)
        .filter(|path| matcher.is_match(path.strip_prefix(&base).unwrap_or(path)))
        .map(|path| display(root, &path))
        .collect();
    found.sort();
    Ok(ToolResult::Text {
        text: capped(found, MAX_ENTRIES, "No files match."),
    })
}

fn grep(root: &Path, args: Value) -> Result<ToolResult, String> {
    #[derive(Deserialize)]
    struct Args {
        pattern: String,
        path: Option<String>,
        glob: Option<String>,
        ignore_case: Option<bool>,
    }
    let args: Args = parse(args)?;
    let base = resolve(root, args.path.as_deref().unwrap_or(".")).0;
    let regex = RegexBuilder::new(&args.pattern)
        .case_insensitive(args.ignore_case.unwrap_or(false))
        .build()
        .map_err(|e| format!("Invalid regular expression: {e}"))?;
    let filter = args.glob.as_deref().map(matcher).transpose()?;
    let mut matches = Vec::new();
    'files: for path in walk(&base) {
        let relative = path.strip_prefix(&base).unwrap_or(&path);
        if filter.as_ref().is_some_and(|f| !f.is_match(relative)) {
            continue;
        }
        if fs::metadata(&path).map_or(true, |m| m.len() > MAX_GREP_FILE_BYTES) {
            continue;
        }
        let Ok(bytes) = fs::read(&path) else { continue };
        if is_binary(&bytes) {
            continue;
        }
        let name = display(root, &path);
        for (number, line) in String::from_utf8_lossy(&bytes).lines().enumerate() {
            if regex.is_match(line) {
                let line: String = line.trim_end().chars().take(300).collect();
                matches.push(format!("{name}:{}: {line}", number + 1));
                if matches.len() > MAX_MATCHES {
                    break 'files;
                }
            }
        }
    }
    Ok(ToolResult::Text {
        text: capped(matches, MAX_MATCHES, "No matches."),
    })
}

fn read_text(root: &Path, given: &str) -> Result<String, String> {
    let bytes =
        fs::read(resolve(root, given).0).map_err(|e| format!("Cannot read {given}: {e}"))?;
    if is_binary(&bytes) {
        return Err(format!("{given} looks like a binary file."));
    }
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

/// The text of a file that is written back after an edit: only when it is valid UTF-8.
/// A lossy reading would turn every byte of an older encoding (Windows-1251, Latin-1) into
/// U+FFFD, and the edit would save that over the whole file.
fn read_text_exact(root: &Path, given: &str) -> Result<String, String> {
    let bytes =
        fs::read(resolve(root, given).0).map_err(|e| format!("Cannot read {given}: {e}"))?;
    if is_binary(&bytes) {
        return Err(format!("{given} looks like a binary file."));
    }
    String::from_utf8(bytes).map_err(|_| {
        format!(
            "{given} is not valid UTF-8 (an older encoding such as Windows-1251?). Editing it              here would damage its text: convert it to UTF-8 first."
        )
    })
}

fn is_binary(bytes: &[u8]) -> bool {
    bytes.iter().take(8192).any(|b| *b == 0)
}

/// Files under `base`, skipping `.git` and whatever git ignores.
fn walk(base: &Path) -> impl Iterator<Item = std::path::PathBuf> {
    WalkBuilder::new(base)
        .hidden(false)
        .filter_entry(|entry| entry.file_name() != ".git")
        .sort_by_file_name(Ord::cmp)
        .build()
        .flatten()
        .filter(|entry| entry.file_type().is_some_and(|t| t.is_file()))
        .map(|entry| entry.into_path())
}

fn matcher(pattern: &str) -> Result<globset::GlobMatcher, String> {
    GlobBuilder::new(pattern)
        .literal_separator(true)
        .build()
        .map(|glob| glob.compile_matcher())
        .map_err(|e| format!("Invalid glob pattern: {e}"))
}

/// Path for the model and the user: relative to the project with forward slashes when inside it.
fn display(root: &Path, path: &Path) -> String {
    let shown = path.strip_prefix(root).unwrap_or(path);
    shown.to_string_lossy().replace('\\', "/")
}

fn capped(mut lines: Vec<String>, max: usize, empty: &str) -> String {
    if lines.is_empty() {
        return empty.to_string();
    }
    let total = lines.len();
    if total > max {
        lines.truncate(max);
        lines.push(format!(
            "[Showing the first {max} results, there are more. Narrow the search.]"
        ));
    }
    lines.join("\n")
}

fn diff(root: &Path, path: &Path, old: &str, new: &str) -> ToolResult {
    let name = display(root, path);
    let diff = TextDiff::from_lines(old, new)
        .unified_diff()
        .header(&format!("a/{name}"), &format!("b/{name}"))
        .to_string();
    ToolResult::Diff { path: name, diff }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(result: Result<ToolResult, String>) -> String {
        match result.unwrap() {
            ToolResult::Text { text } | ToolResult::File { text, .. } => text,
            other => panic!("expected text, got {other:?}"),
        }
    }

    #[test]
    fn a_file_that_is_not_utf8_is_not_edited_into_replacement_characters() {
        let dir = tempfile::tempdir().unwrap();
        // "Привет, мир" in Windows-1251, then a line to edit.
        let mut original = vec![
            0xCF, 0xF0, 0xE8, 0xE2, 0xE5, 0xF2, b',', b' ', 0xEC, 0xE8, 0xF0, b'\n',
        ];
        original.extend_from_slice(b"version = 1\n");
        let path = dir.path().join("old.txt");
        fs::write(&path, &original).unwrap();
        let result = edit_file(
            dir.path(),
            json!({"path": "old.txt", "old_string": "version = 1", "new_string": "version = 2"}),
        );
        assert!(
            result.is_err(),
            "edited a file it cannot read back as it was"
        );
        assert_eq!(fs::read(&path).unwrap(), original, "the file was damaged");
    }

    fn project() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("src/deep")).unwrap();
        fs::write(
            dir.path().join("src/main.rs"),
            "fn main() {\n    println!(\"hi\");\n}\n",
        )
        .unwrap();
        fs::write(
            dir.path().join("src/deep/lib.rs"),
            "pub fn answer() -> u32 { 42 }\n",
        )
        .unwrap();
        fs::write(dir.path().join("notes.txt"), "one\ntwo\nthree\n").unwrap();
        dir
    }

    #[test]
    fn read_with_offset_and_limit() {
        let dir = project();
        assert_eq!(
            text(read_file(dir.path(), json!({ "path": "notes.txt" }))),
            "one\ntwo\nthree\n"
        );
        let part = text(read_file(
            dir.path(),
            json!({ "path": "notes.txt", "offset": 2, "limit": 1 }),
        ));
        assert_eq!(
            part,
            "two\n\n[Lines 2-2 of 3. Pass offset to read further.]"
        );
        assert!(read_file(dir.path(), json!({ "path": "missing.txt" }))
            .unwrap_err()
            .contains("Cannot read"));
        assert!(read_file(dir.path(), json!({}))
            .unwrap_err()
            .contains("Invalid arguments"));
        fs::write(dir.path().join("blob.bin"), [1u8, 0, 2]).unwrap();
        assert!(read_file(dir.path(), json!({ "path": "blob.bin" }))
            .unwrap_err()
            .contains("binary"));
    }

    #[test]
    fn write_creates_folders_and_reports_a_diff() {
        let dir = project();
        let result = write_file(
            dir.path(),
            json!({ "path": "new/file.txt", "content": "hello\n" }),
        )
        .unwrap();
        assert_eq!(
            fs::read_to_string(dir.path().join("new/file.txt")).unwrap(),
            "hello\n"
        );
        let ToolResult::File {
            path,
            action,
            size,
            preview,
            diff,
            ..
        } = result
        else {
            panic!("expected a file")
        };
        assert_eq!(path, "new/file.txt");
        assert_eq!(action, henia_protocol::FileAction::Created);
        assert_eq!((size, preview.as_deref()), (6, Some("hello\n")));
        assert!(diff.unwrap().contains("+hello"));
        // A file whose name holds secrets: no preview and no diff for the widget.
        let ToolResult::File {
            secret,
            preview,
            diff,
            text,
            action,
            ..
        } = write_file(
            dir.path(),
            json!({ "path": ".env", "content": "TOKEN=abc\n" }),
        )
        .unwrap()
        else {
            panic!("expected a file")
        };
        assert!(secret && preview.is_none() && diff.is_none());
        assert_eq!(action, henia_protocol::FileAction::Created);
        assert!(
            text.contains("TOKEN=abc"),
            "the model still sees what it wrote"
        );
        let ToolResult::File { action, mime, .. } = write_file(
            dir.path(),
            json!({ "path": "new/file.txt", "content": "bye\n" }),
        )
        .unwrap() else {
            panic!()
        };
        assert_eq!(
            (action, mime.as_str()),
            (henia_protocol::FileAction::Overwritten, "text/plain")
        );
        let ToolResult::File {
            action,
            preview,
            size,
            ..
        } = read_file(dir.path(), json!({ "path": "src/main.rs" })).unwrap()
        else {
            panic!()
        };
        assert_eq!(action, henia_protocol::FileAction::Read);
        assert_eq!(size, 34);
        assert!(preview.unwrap().starts_with("fn main()"));
    }

    #[test]
    fn edit_replaces_exact_text() {
        let dir = project();
        let args = json!({ "path": "notes.txt", "old_string": "two", "new_string": "2" });
        let ToolResult::Diff { diff, .. } = edit_file(dir.path(), args).unwrap() else {
            panic!("expected a diff")
        };
        assert!(diff.contains("-two") && diff.contains("+2"), "{diff}");
        assert!(diff.contains("--- a/notes.txt"), "{diff}");
        assert_eq!(
            fs::read_to_string(dir.path().join("notes.txt")).unwrap(),
            "one\n2\nthree\n"
        );

        let missing = json!({ "path": "notes.txt", "old_string": "four", "new_string": "4" });
        assert!(edit_file(dir.path(), missing)
            .unwrap_err()
            .contains("not found"));

        fs::write(dir.path().join("dup.txt"), "a\na\n").unwrap();
        let twice = json!({ "path": "dup.txt", "old_string": "a", "new_string": "b" });
        assert!(edit_file(dir.path(), twice)
            .unwrap_err()
            .contains("2 times"));
        let all =
            json!({ "path": "dup.txt", "old_string": "a", "new_string": "b", "replace_all": true });
        edit_file(dir.path(), all).unwrap();
        assert_eq!(
            fs::read_to_string(dir.path().join("dup.txt")).unwrap(),
            "b\nb\n"
        );
    }

    #[test]
    fn edit_matches_crlf_files() {
        let dir = project();
        fs::write(dir.path().join("win.txt"), "first\r\nsecond\r\nthird\r\n").unwrap();
        let args =
            json!({ "path": "win.txt", "old_string": "first\nsecond", "new_string": "1\n2" });
        edit_file(dir.path(), args).unwrap();
        assert_eq!(
            fs::read_to_string(dir.path().join("win.txt")).unwrap(),
            "1\r\n2\r\nthird\r\n"
        );
    }

    #[test]
    fn list_glob_and_grep() {
        let dir = project();
        fs::write(dir.path().join(".gitignore"), "ignored/\n").unwrap();
        fs::create_dir_all(dir.path().join("ignored")).unwrap();
        fs::write(dir.path().join("ignored/skip.rs"), "fn answer() {}\n").unwrap();
        // The ignore rules of git apply only inside a repository.
        fs::create_dir(dir.path().join(".git")).unwrap();

        assert_eq!(
            text(list_dir(dir.path(), json!({}))),
            ".git/\n.gitignore\nignored/\nnotes.txt\nsrc/"
        );
        assert_eq!(
            text(glob(dir.path(), json!({ "pattern": "**/*.rs" }))),
            "src/deep/lib.rs\nsrc/main.rs"
        );
        assert_eq!(
            text(glob(
                dir.path(),
                json!({ "pattern": "*.rs", "path": "src" })
            )),
            "src/main.rs"
        );
        assert_eq!(
            text(glob(dir.path(), json!({ "pattern": "*.md" }))),
            "No files match."
        );

        assert_eq!(
            text(grep(dir.path(), json!({ "pattern": "fn \\w+\\(" }))),
            "src/deep/lib.rs:1: pub fn answer() -> u32 { 42 }\nsrc/main.rs:1: fn main() {"
        );
        let filtered = json!({ "pattern": "PRINTLN", "glob": "**/main.rs", "ignore_case": true });
        assert_eq!(
            text(grep(dir.path(), filtered)),
            "src/main.rs:2:     println!(\"hi\");"
        );
        assert!(grep(dir.path(), json!({ "pattern": "(" }))
            .unwrap_err()
            .contains("Invalid regular expression"));
    }
}
