//! Which commands are checks, and whether the exit code of the command line is that of
//! the check. Strict on purpose: `cat test.txt` checks nothing, and `npm test | tail` or
//! `npm test || true` ends with the code of another program.

use henia_protocol::EvidenceKind;

/// A command line that runs a check.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Check {
    pub kind: EvidenceKind,
    /// The exit code of the line is the check's.
    pub clear: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Join {
    Start,
    And,
    Or,
    Next,
    Pipe,
    Background,
}

/// Splits a line at its operators, outside quotes. Each part has the operator before it.
fn segments(line: &str) -> Vec<(Join, String)> {
    let mut out = Vec::new();
    let mut join = Join::Start;
    let mut part = String::new();
    let mut quote: Option<char> = None;
    let chars: Vec<char> = line.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        let next = chars.get(i + 1).copied();
        if let Some(q) = quote {
            if c == q {
                quote = None;
            }
            part.push(c);
            i += 1;
            continue;
        }
        let (operator, length) = match (c, next) {
            ('"' | '\'', _) => {
                quote = Some(c);
                (None, 1)
            }
            ('&', Some('&')) => (Some(Join::And), 2),
            ('|', Some('|')) => (Some(Join::Or), 2),
            ('|', Some('&')) => (Some(Join::Pipe), 2),
            ('|', _) => (Some(Join::Pipe), 1),
            (';' | '\n', _) => (Some(Join::Next), 1),
            // `2>&1`, `&>file`, and PowerShell's call operator at the start of a part.
            ('&', _) if !part.ends_with('>') && next != Some('>') && !part.trim().is_empty() => {
                (Some(Join::Background), 1)
            }
            _ => (None, 1),
        };
        match operator {
            Some(operator) => {
                push(&mut out, join, &part);
                part.clear();
                join = operator;
            }
            None => part.push(c),
        }
        i += length;
    }
    push(&mut out, join, &part);
    // A line that ends in `&` runs in the background: an empty part tells.
    if join == Join::Background && part.trim().is_empty() {
        out.push((Join::Background, String::new()));
    }
    out
}

fn push(out: &mut Vec<(Join, String)>, join: Join, part: &str) {
    let part = part.trim();
    if !part.is_empty() && !part.starts_with('#') {
        out.push((join, part.to_string()));
    }
}

fn words(part: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut word = String::new();
    let mut quote = None;
    let mut open = false;
    for c in part.chars() {
        match quote {
            Some(q) if c == q => quote = None,
            Some(_) => word.push(c),
            None if c == '"' || c == '\'' => {
                quote = Some(c);
                open = true;
            }
            None if c.is_whitespace() => {
                if open || !word.is_empty() {
                    out.push(std::mem::take(&mut word));
                }
                open = false;
            }
            None => word.push(c),
        }
    }
    if open || !word.is_empty() {
        out.push(word);
    }
    out
}

/// The program's name without its folder and Windows extension.
fn program(word: &str) -> String {
    let name = word.rsplit(['/', '\\']).next().unwrap_or(word);
    let lower = name.to_ascii_lowercase();
    for ext in [".exe", ".cmd", ".bat", ".ps1"] {
        if let Some(stem) = lower.strip_suffix(ext) {
            return stem.to_string();
        }
    }
    lower
}

fn is_assignment(word: &str) -> bool {
    word.split_once('=').is_some_and(|(name, _)| {
        !name.is_empty()
            && !name.starts_with(|c: char| c.is_ascii_digit())
            && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
    })
}

/// The command inside `bash -lc "..."`, `powershell -Command ...`, `cmd /c ...`.
pub(crate) fn unwrap_shell(line: &str) -> String {
    let line = line.trim();
    let mut rest = line;
    let mut take = || -> Option<String> {
        rest = rest.trim_start();
        let end = if rest.starts_with(['"', '\'']) {
            let quote = rest.chars().next()?;
            rest[1..].find(quote)? + 2
        } else {
            rest.find(char::is_whitespace).unwrap_or(rest.len())
        };
        let word = rest[..end].trim_matches(['"', '\'']).to_string();
        rest = &rest[end..];
        (!word.is_empty()).then_some(word)
    };
    let Some(shell) = take().map(|w| program(&w)) else {
        return line.to_string();
    };
    let found = match shell.as_str() {
        "bash" | "sh" | "zsh" | "dash" => loop {
            match take() {
                Some(flag) if flag.starts_with('-') && !flag.starts_with("--") => {
                    if flag.contains('c') {
                        break true;
                    }
                }
                Some(flag) if flag.starts_with("--") => {}
                _ => break false,
            }
        },
        "powershell" | "pwsh" => loop {
            match take().map(|f| f.to_ascii_lowercase()) {
                Some(flag) if flag == "-command" || flag == "-c" => break true,
                Some(flag) if flag == "-executionpolicy" || flag == "-ep" => {
                    take();
                }
                Some(flag) if flag.starts_with('-') && flag != "-file" => {}
                _ => break false,
            }
        },
        "cmd" => loop {
            match take().map(|f| f.to_ascii_lowercase()) {
                Some(flag) if flag == "/c" => break true,
                Some(flag) if flag.starts_with('/') => {}
                _ => break false,
            }
        },
        _ => false,
    };
    if !found {
        return line.to_string();
    }
    let inner = rest.trim();
    let quoted = inner.len() > 1
        && ['"', '\'']
            .iter()
            .any(|q| inner.starts_with(*q) && inner[1..].find(*q) == Some(inner.len() - 2));
    if quoted {
        inner[1..inner.len() - 1].trim().to_string()
    } else {
        inner.to_string()
    }
}

/// A program and its arguments as one line. An argument with spaces is quoted, so that
/// its text is not read as a command; the script of `sh -c` is one.
pub(crate) fn from_argv(program: &str, args: &[String]) -> String {
    let joined = std::iter::once(program)
        .chain(args.iter().map(String::as_str))
        .collect::<Vec<_>>()
        .join(" ");
    if args.is_empty() || unwrap_shell(&joined) != joined {
        return joined;
    }
    let mut line = program.to_string();
    for arg in args {
        let word =
            arg.is_empty() || arg.contains(|c: char| c.is_whitespace() || "&|;'".contains(c));
        if word {
            line.push_str(&format!(" \"{}\"", arg.replace('"', "'")));
        } else {
            line.push_str(&format!(" {arg}"));
        }
    }
    line
}

/// What a script or a make target checks, by its name.
fn by_name(name: &str) -> Option<EvidenceKind> {
    let name = name.to_ascii_lowercase();
    let parts: Vec<&str> = name.split([':', '-', '_', '.']).collect();
    let has = |words: &[&str]| parts.iter().any(|p| words.contains(p));
    if has(&[
        "fix", "watch", "update", "write", "install", "setup", "list",
    ]) {
        return None;
    }
    if has(&["typecheck", "types", "tsc", "typescript"]) || name.contains("type-check") {
        return Some(EvidenceKind::Types);
    }
    if has(&["lint", "eslint", "clippy", "stylelint"]) || name.contains("format:check") {
        return Some(EvidenceKind::Lint);
    }
    if has(&["test", "tests", "e2e", "spec", "unit", "vitest", "jest"]) {
        return Some(EvidenceKind::Test);
    }
    if has(&["check", "verify"]) {
        return Some(EvidenceKind::Command);
    }
    has(&["build"]).then_some(EvidenceKind::Build)
}

/// Words that are not flags; `values` are the flags followed by a value.
fn plain<'a>(args: &'a [String], values: &[&str]) -> Vec<&'a str> {
    let mut out = Vec::new();
    let mut skip = false;
    for arg in args {
        if skip {
            skip = false;
        } else if values.contains(&arg.as_str()) {
            skip = true;
        } else if !arg.starts_with('-') && !arg.starts_with('+') {
            out.push(arg.as_str());
        }
    }
    out
}

fn tool(words: &[String]) -> Option<EvidenceKind> {
    use EvidenceKind::{Build, Lint, Test, Types};
    let first = words.first()?;
    if is_assignment(first) || first == "&" || first == "(" {
        return tool(&words[1..]);
    }
    let args = &words[1..];
    let has = |flags: &[&str]| args.iter().any(|a| flags.contains(&a.as_str()));
    // These print something and check nothing.
    if has(&[
        "--help",
        "--version",
        "--no-run",
        "--list",
        "--listTests",
        "--list-tests",
        "--collect-only",
        "--co",
        "--dry-run",
        "--showConfig",
        "--init",
    ]) {
        return None;
    }
    let name = program(first);
    match name.as_str() {
        "cargo" => {
            let sub = plain(args, &["--manifest-path", "-p", "--config", "-C"]);
            match *sub.first()? {
                "test" | "t" | "nextest" => Some(Test),
                "clippy" => Some(Lint),
                "check" | "c" => Some(Types),
                "build" | "b" => Some(Build),
                "fmt" if has(&["--check"]) => Some(Lint),
                _ => None,
            }
        }
        "npm" | "pnpm" | "yarn" | "bun" => {
            let sub = plain(
                args,
                &[
                    "--prefix",
                    "-C",
                    "--dir",
                    "--cwd",
                    "--filter",
                    "-F",
                    "-w",
                    "--workspace",
                ],
            );
            match (*sub.first()?, sub.get(1)) {
                ("test" | "t" | "tst", _) => Some(Test),
                ("run" | "run-script", Some(script)) => by_name(script),
                ("exec" | "x" | "dlx", Some(inner)) => {
                    let at = args.iter().position(|a| a == inner)?;
                    tool(&args[at..])
                }
                ("workspace", Some(_)) => by_name(sub.get(2)?),
                (
                    "install" | "i" | "add" | "ci" | "remove" | "run" | "run-script" | "publish"
                    | "init" | "create" | "exec",
                    _,
                ) => None,
                (script, _) if name != "npm" => {
                    let at = args.iter().position(|a| a == script)?;
                    tool(&args[at..]).or_else(|| by_name(script))
                }
                _ => None,
            }
        }
        "npx" | "bunx" | "uvx" => {
            let at = args.iter().position(|a| !a.starts_with('-'))?;
            tool(&args[at..])
        }
        "poetry" | "uv" | "pipenv" | "pdm" | "hatch" | "rye"
            if args.first().is_some_and(|a| a == "run") =>
        {
            tool(&args[1..])
        }
        "bundle" if args.first().is_some_and(|a| a == "exec") => tool(&args[1..]),
        "time" | "env" | "nice" | "call" => tool(args),
        "timeout" => {
            let at = args.iter().position(|a| !a.starts_with('-'))?;
            tool(&args[at + 1..])
        }
        "python" | "python3" | "py" => {
            if let Some(at) = args.iter().position(|a| a == "-m") {
                return match args.get(at + 1)?.as_str() {
                    "unittest" => Some(Test),
                    _ => tool(&args[at + 1..]),
                };
            }
            let sub = plain(args, &[]);
            (sub.first()?.ends_with("manage.py") && sub.get(1) == Some(&"test")).then_some(Test)
        }
        "node" => has(&["--test"]).then_some(Test),
        "deno" => match *plain(args, &[]).first()? {
            "test" => Some(Test),
            "check" => Some(Types),
            "lint" => Some(Lint),
            _ => None,
        },
        "go" => match *plain(args, &["-C"]).first()? {
            "test" => Some(Test),
            "vet" => Some(Lint),
            "build" => Some(Build),
            _ => None,
        },
        "dotnet" | "swift" | "zig" | "mix" | "composer" | "flutter" | "dart" => {
            match *plain(args, &[]).first()? {
                "test" => Some(Test),
                "analyze" => Some(Lint),
                "build" => Some(Build),
                _ => None,
            }
        }
        "vitest" | "jest" | "mocha" | "ava" | "pytest" | "py.test" | "tox" | "nox" | "phpunit"
        | "rspec" | "ctest" => Some(Test),
        "playwright" => has(&["test"]).then_some(Test),
        "cypress" => has(&["run"]).then_some(Test),
        "tsc" | "vue-tsc" | "svelte-check" | "mypy" | "pyright" => Some(Types),
        "eslint" | "stylelint" | "oxlint" | "flake8" | "pylint" | "shellcheck" => Some(Lint),
        "ruff" => match *plain(args, &[]).first()? {
            "check" => Some(Lint),
            "format" if has(&["--check"]) => Some(Lint),
            _ => None,
        },
        "biome" => matches!(*plain(args, &[]).first()?, "check" | "lint" | "ci").then_some(Lint),
        "golangci-lint" => has(&["run"]).then_some(Lint),
        "prettier" | "black" => has(&["--check", "-c"]).then_some(Lint),
        "make" | "gmake" | "just" | "task" | "rake" => plain(args, &["-C", "-f", "-j"])
            .into_iter()
            .find_map(by_name),
        "gradle" | "gradlew" | "mvn" | "mvnw" => plain(args, &["-f", "-p", "-pl"])
            .into_iter()
            .find_map(|target| match target.rsplit(':').next().unwrap_or(target) {
                "test" | "check" | "verify" => Some(Test),
                "build" | "assemble" | "compile" | "package" => Some(Build),
                "lint" => Some(Lint),
                _ => None,
            }),
        _ => None,
    }
}

/// PowerShell keeps the exit code of the program before these, and they read all of it.
fn passes_through(part: &str) -> bool {
    let words = words(part);
    match words.first().map(|w| w.to_ascii_lowercase()).as_deref() {
        Some("out-string" | "out-host" | "select-string" | "tee-object") => true,
        Some("select-object" | "select") => words
            .get(1)
            .is_some_and(|w| w.eq_ignore_ascii_case("-last")),
        _ => false,
    }
}

/// Whether the line runs a check, and whether its exit code says how it went. `powershell`:
/// the line ran in Windows PowerShell through Henia, which ends with the code of the last
/// program.
pub(crate) fn classify(line: &str, powershell: bool) -> Option<Check> {
    let line = unwrap_shell(line);
    let parts = segments(&line);
    let kinds: Vec<Option<EvidenceKind>> = parts.iter().map(|(_, p)| tool(&words(p))).collect();
    let first = kinds.iter().position(Option::is_some)?;
    // Tests say more than a build before them.
    let kind = kinds.iter().flatten().copied().min_by_key(|k| match k {
        EvidenceKind::Test => 0,
        EvidenceKind::Types => 1,
        EvidenceKind::Lint => 2,
        EvidenceKind::Command => 3,
        _ => 4,
    })?;
    let pipefail = parts[..first].iter().any(|(_, p)| {
        let words = words(p);
        words.first().is_some_and(|w| w == "set") && words.iter().any(|w| w == "pipefail")
    });
    let clear = parts[first].0 != Join::Or
        && parts[first + 1..].iter().all(|(join, part)| match join {
            Join::And => true,
            Join::Pipe => pipefail || (powershell && passes_through(part)),
            _ => false,
        });
    Some(Check { kind, clear })
}

/// `cd some/folder && command` as the folder and the command. `None`: no such start.
pub(crate) fn split_cd(line: &str) -> Option<(String, String)> {
    let rest = line.trim_start();
    let lower = rest.to_ascii_lowercase();
    let word = ["cd", "set-location", "pushd"]
        .into_iter()
        .find(|w| lower.starts_with(&format!("{w} ")))?;
    let rest = rest[word.len()..].trim_start();
    let parts = segments(rest);
    let (_, folder) = parts.first()?;
    let folder = words(folder);
    let [folder] = folder.as_slice() else {
        return None;
    };
    let (join, _) = parts.get(1)?;
    if !matches!(join, Join::And | Join::Next) {
        return None;
    }
    // The rest of the line as it was written, after the first operator outside quotes.
    let mut quote = None;
    let at = rest.char_indices().find_map(|(i, c)| match quote {
        Some(q) => {
            if c == q {
                quote = None;
            }
            None
        }
        None if c == '"' || c == '\'' => {
            quote = Some(c);
            None
        }
        None => matches!(c, '&' | ';' | '\n').then_some(i),
    })?;
    let command = rest[at..].trim_start_matches(['&', ';', '\n', ' ']).trim();
    Some((folder.clone(), command.to_string()))
}

/// The command without the `NAME=value` words before it: values may be secret.
pub(crate) fn without_env(line: &str) -> String {
    let mut rest = line.trim();
    loop {
        // PowerShell: `$env:NAME = 'value'; command`.
        if rest.to_ascii_lowercase().starts_with("$env:") {
            match segments(rest).get(1) {
                Some((Join::Next, _)) => {}
                _ => return rest.to_string(),
            }
            let mut quote = None;
            let end = rest.char_indices().find_map(|(i, c)| match quote {
                Some(q) => {
                    if c == q {
                        quote = None;
                    }
                    None
                }
                None if c == '"' || c == '\'' => {
                    quote = Some(c);
                    None
                }
                None => matches!(c, ';' | '\n').then_some(i),
            });
            match end {
                Some(end) => rest = rest[end + 1..].trim_start(),
                None => return rest.to_string(),
            }
            continue;
        }
        let mut quote = None;
        let end = rest
            .char_indices()
            .find_map(|(i, c)| match quote {
                Some(q) => {
                    if c == q {
                        quote = None;
                    }
                    None
                }
                None if c == '"' || c == '\'' => {
                    quote = Some(c);
                    None
                }
                None => c.is_whitespace().then_some(i),
            })
            .unwrap_or(rest.len());
        if end == rest.len() || !is_assignment(&rest[..end]) {
            return rest.to_string();
        }
        rest = rest[end..].trim_start();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use EvidenceKind::{Build, Command, Lint, Test, Types};

    fn check(line: &str) -> Option<(EvidenceKind, bool)> {
        classify(line, false).map(|c| (c.kind, c.clear))
    }

    #[test]
    fn known_checks_are_recognised() {
        for (line, kind) in [
            ("cargo test -p my-core", Test),
            ("cargo +nightly clippy --all-targets -- -D warnings", Lint),
            ("cargo fmt --check", Lint),
            ("cargo build --release", Build),
            ("npm test", Test),
            ("npm run typecheck", Types),
            ("npm run check", Command),
            ("npm --prefix apps/ui run test:unit", Test),
            ("pnpm -C apps/ui lint", Lint),
            ("yarn vitest run src/a.test.ts", Test),
            ("pnpm exec tsc --noEmit", Types),
            ("npx --yes vitest run", Test),
            ("./node_modules/.bin/eslint src", Lint),
            ("CI=1 NODE_ENV=test npm test", Test),
            ("python -m pytest -q", Test),
            ("uv run pytest tests/a.py", Test),
            ("go test ./...", Test),
            ("make lint", Lint),
            ("./gradlew :app:testDebug :app:check", Test),
            ("timeout 60 cargo test", Test),
            ("bash -lc \"npm test\"", Test),
            ("bash -lc npm test", Test),
            ("powershell.exe -NoProfile -Command \"npm run lint\"", Lint),
            ("cd apps/ui && npm test 2>&1", Test),
            ("npm run build && npm test", Test),
        ] {
            assert_eq!(check(line), Some((kind, true)), "{line}");
        }
    }

    #[test]
    fn other_commands_are_no_checks() {
        for line in [
            "cat test.txt",
            "git commit -m \"npm test passes\"",
            "echo \"cargo test\"",
            "grep -rn test src",
            "cargo test --no-run",
            "cargo run",
            "cargo fmt",
            "npm install jest",
            "npm run test:watch",
            "npm run lint:fix",
            "pytest --collect-only",
            "tsc --version",
            "ls tests",
            "",
        ] {
            assert_eq!(check(line), None, "{line}");
        }
    }

    #[test]
    fn a_hidden_exit_code_is_told() {
        for line in [
            "npm test | tail -5",
            "npm test || true",
            "npm test; echo done",
            "npm test &",
            "npm test > log.txt & sleep 5",
            "false || npm test",
            "npm test\ncat log.txt",
        ] {
            assert_eq!(check(line), Some((Test, false)), "{line}");
        }
        for line in [
            "set -o pipefail; npm test | tail -5",
            "git status; npm test",
            "npm test > log.txt 2>&1",
            "npm test && echo done",
        ] {
            assert_eq!(check(line), Some((Test, true)), "{line}");
        }
        let line = "npm test 2>&1 | Select-Object -Last 30";
        assert!(classify(line, true).unwrap().clear);
        assert!(!classify(line, false).unwrap().clear);
        assert!(
            !classify("npm test | Select-Object -First 3", true)
                .unwrap()
                .clear
        );
    }

    #[test]
    fn the_folder_and_the_environment_come_off() {
        assert_eq!(
            split_cd("cd apps/ui && npm test && npm run lint"),
            Some(("apps/ui".into(), "npm test && npm run lint".into()))
        );
        assert_eq!(
            split_cd("Set-Location \"my app\"; npm test"),
            Some(("my app".into(), "npm test".into()))
        );
        assert_eq!(split_cd("cd apps/ui"), None);
        assert_eq!(split_cd("cdk test"), None);
        assert_eq!(without_env("API_KEY=abc CI=1 npm test"), "npm test");
        assert_eq!(without_env("TOKEN='a b' npm test"), "npm test");
        assert_eq!(without_env("$env:KEY = 'x;y'; npm test"), "npm test");
        assert_eq!(without_env("npm test A=1"), "npm test A=1");
    }
}
