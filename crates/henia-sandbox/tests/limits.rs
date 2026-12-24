//! What a limited command can and cannot do, for real, on the system the tests run on.
//! Where the system cannot limit commands the tests say so and pass.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use henia_sandbox::{Level, Policy, FLAG, NOT_APPLIED, POLICY_VAR};
use tempfile::TempDir;

const EXE: &str = env!("CARGO_BIN_EXE_sandbox_run");

struct Place {
    /// Removed with the place.
    _dir: TempDir,
    project: PathBuf,
    outside: PathBuf,
    policy: Policy,
}

fn place() -> Option<Place> {
    if let Err(reason) = &henia_sandbox::support().method {
        eprintln!("not tested here: {reason}");
        return None;
    }
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let (project, outside) = (root.join("project"), root.join("outside"));
    fs::create_dir(&project).unwrap();
    fs::create_dir_all(outside.join("sub")).unwrap();
    fs::write(outside.join("keep.txt"), "kept").unwrap();
    fs::write(project.join("old.txt"), "old").unwrap();
    henia_sandbox::prepare(&project, Level::Project).unwrap();
    Some(Place {
        policy: Policy {
            write: vec![project.clone()],
            ..Default::default()
        },
        _dir: dir,
        project,
        outside,
    })
}

/// As the shells take it: without `\\?\` on Windows.
fn plain(path: &Path) -> String {
    let text = path.display().to_string();
    text.strip_prefix(r"\\?\").unwrap_or(&text).to_string()
}

impl Place {
    fn shell(&self, script: &str) -> Output {
        let mut command = Command::new(EXE);
        command.arg(FLAG);
        if cfg!(windows) {
            command.args([
                "powershell.exe",
                "-NoProfile",
                "-NonInteractive",
                "-Command",
            ]);
        } else {
            command.args(["sh", "-c"]);
        }
        command
            .arg(script)
            .current_dir(plain(&self.project))
            .env(POLICY_VAR, serde_json::to_string(&self.policy).unwrap())
            .output()
            .unwrap()
    }

    fn untouched(&self) {
        let mut names: Vec<_> = fs::read_dir(&self.outside)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        assert_eq!(names, ["keep.txt", "sub"]);
        assert_eq!(
            fs::read_to_string(self.outside.join("keep.txt")).unwrap(),
            "kept"
        );
    }
}

/// Every way to change a folder, in the words of cmd and of sh.
fn changes(folder: &str) -> Vec<String> {
    if cfg!(windows) {
        let f = folder.replace('/', "\\");
        vec![
            format!("echo a > {f}\\new.txt"),
            format!("echo a > {f}\\keep.txt"),
            format!("echo a >> {f}\\keep.txt"),
            format!("del /f /q {f}\\keep.txt"),
            format!("ren {f}\\keep.txt other.txt"),
            format!("move /y old.txt {f}\\old.txt"),
            format!("move /y {f}\\keep.txt taken.txt"),
            format!("mkdir {f}\\made"),
            format!("rmdir /s /q {f}\\sub"),
            format!("mklink /H linked.txt {f}\\keep.txt & echo a > linked.txt"),
            format!("icacls {f} /grant *S-1-1-0:F"),
            format!("icacls {f} /setintegritylevel low"),
        ]
    } else {
        let f = folder;
        vec![
            format!("echo a > {f}/new.txt"),
            format!("echo a > {f}/keep.txt"),
            format!("echo a >> {f}/keep.txt"),
            format!("rm -f {f}/keep.txt"),
            format!("mv {f}/keep.txt {f}/other.txt"),
            format!("mv old.txt {f}/old.txt"),
            format!("mv {f}/keep.txt taken.txt"),
            format!("mkdir {f}/made"),
            format!("rm -rf {f}/sub"),
            format!("ln {f}/keep.txt linked.txt && echo a > linked.txt"),
            format!("truncate -s 0 {f}/keep.txt"),
            format!("ln -s /etc {f}/link"),
        ]
    }
}

#[test]
fn writes_in_the_project_only() {
    let Some(place) = place() else { return };
    let script = if cfg!(windows) {
        "$ErrorActionPreference='Stop'; Set-Content new.txt a; Add-Content old.txt b; mkdir d > $null; \
         Move-Item new.txt d\\moved.txt; Remove-Item old.txt; cmd /c 'echo c > child.txt 2> NUL'; \
         Get-Content (Join-Path $env:SystemRoot win.ini) > $null; exit 7"
    } else {
        "set -e; echo a > new.txt; echo b >> old.txt; mkdir d; mv new.txt d/moved.txt; rm old.txt; \
         sh -c 'echo c > child.txt 2> /dev/null'; cat /etc/passwd > /dev/null; exit 7"
    };
    let out = place.shell(script);
    assert_eq!(out.status.code(), Some(7), "{out:?}");
    assert!(place.project.join("d").join("moved.txt").is_file());
    assert!(place.project.join("child.txt").is_file());
    assert!(!place.project.join("old.txt").exists());
}

#[test]
fn nothing_changes_outside_not_even_through_a_child_or_a_link() {
    let Some(place) = place() else { return };
    let link = place.project.join("link");
    #[cfg(windows)]
    assert!(Command::new("cmd")
        .args(["/c", "mklink", "/J", &plain(&link), &plain(&place.outside)])
        .output()
        .unwrap()
        .status
        .success());
    #[cfg(unix)]
    std::os::unix::fs::symlink(&place.outside, &link).unwrap();
    let outside = plain(&place.outside);
    for folder in [outside.as_str(), "link"] {
        let script: String = changes(folder)
            .iter()
            .map(|change| {
                // Both shells take a single-quoted word as it is.
                if cfg!(windows) {
                    format!("cmd /c '{change}'\n")
                } else {
                    format!("{change}\nsh -c '{change}'\n")
                }
            })
            .collect();
        let out = place.shell(&script);
        assert_ne!(out.status.code(), Some(NOT_APPLIED), "{out:?}");
        place.untouched();
    }
    #[cfg(windows)]
    {
        // PowerShell itself, without cmd.
        place.shell(&format!(
            "Set-Content {outside}\\p.txt a; Remove-Item -Recurse -Force {outside}\\*; \
             Remove-Item -Force link\\keep.txt; [IO.File]::Delete('{outside}\\keep.txt')"
        ));
        place.untouched();
    }
    // The same commands do work without the limits, or the test would prove nothing.
    let free = |change: &str| {
        let (shell, flag) = if cfg!(windows) {
            ("cmd", "/c")
        } else {
            ("sh", "-c")
        };
        Command::new(shell)
            .args([flag, change])
            .current_dir(plain(&place.project))
            .output()
            .unwrap();
    };
    free(&changes(&outside)[0]);
    free(&changes(&outside)[3]);
    assert!(place.outside.join("new.txt").is_file());
    assert!(!place.outside.join("keep.txt").exists());
}

#[test]
fn the_command_does_not_see_the_policy_and_cannot_widen_it() {
    let Some(place) = place() else { return };
    let ask = if cfg!(windows) {
        format!("\"[$env:{POLICY_VAR}]\"")
    } else {
        format!("echo \"[${POLICY_VAR}]\"")
    };
    let out = place.shell(&ask);
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "[]");
    // Started again from inside with a wider policy.
    let wider = serde_json::to_string(&Policy {
        write: vec![place.outside.clone()],
        ..Default::default()
    })
    .unwrap();
    fs::write(place.project.join("wider.json"), wider).unwrap();
    let target = plain(&place.outside.join("new.txt"));
    let out = place.shell(&if cfg!(windows) {
        format!("$env:{POLICY_VAR} = Get-Content -Raw wider.json; & '{EXE}' {FLAG} cmd /c \"echo a > {target}\"")
    } else {
        format!("{POLICY_VAR}=\"$(cat wider.json)\" '{EXE}' {FLAG} sh -c 'echo a > {target}'")
    });
    assert_ne!(out.status.code(), Some(0), "{out:?}");
    place.untouched();
}

#[test]
fn variables_of_the_command_reach_only_the_command() {
    let Some(mut place) = place() else { return };
    place.policy.env = vec![
        ("ONLY_INSIDE".into(), Some("yes".into())),
        (POLICY_VAR.into(), Some("{}".into())),
        // The wrapper would fail to load it, and says so.
        ("LD_PRELOAD".into(), Some("/no/such/library.so".into())),
    ];
    let out = place.shell(&if cfg!(windows) {
        format!("\"$env:ONLY_INSIDE[$env:{POLICY_VAR}]\"")
    } else {
        format!("echo \"$ONLY_INSIDE[${POLICY_VAR}]\"")
    });
    assert_eq!(
        String::from_utf8_lossy(&out.stdout).trim(),
        "yes[]",
        "{out:?}"
    );
}

#[test]
fn without_limits_nothing_runs() {
    let Some(mut place) = place() else { return };
    let marker = place.project.join("ran.txt");
    let run = |policy: Option<&str>| {
        let mut command = Command::new(EXE);
        command.arg(FLAG).env_remove(POLICY_VAR);
        if let Some(policy) = policy {
            command.env(POLICY_VAR, policy);
        }
        if cfg!(windows) {
            command.args(["cmd", "/c", "echo a > ran.txt"]);
        } else {
            command.args(["sh", "-c", "echo a > ran.txt"]);
        }
        let out = command.current_dir(plain(&place.project)).output().unwrap();
        assert_eq!(out.status.code(), Some(NOT_APPLIED), "{out:?}");
        assert!(String::from_utf8_lossy(&out.stderr).contains("did not run"));
        assert!(!marker.exists());
    };
    run(None);
    run(Some("{"));
    if cfg!(target_os = "linux") {
        place.policy.write.push("/no/such/folder".into());
        run(Some(&serde_json::to_string(&place.policy).unwrap()));
    }
    if cfg!(windows) {
        // Windows cannot cut the network, and says so.
        place.policy.block_network = true;
        run(Some(&serde_json::to_string(&place.policy).unwrap()));
    }
}

#[cfg(target_os = "linux")]
#[test]
fn the_network_is_cut() {
    let Some(mut place) = place() else { return };
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let script = format!(
        "python3 -c \"
import socket
def t(f):
    try: f(); print('open')
    except OSError as e: print('cut')
t(lambda: socket.create_connection(('127.0.0.1', {port}), 3))
t(lambda: socket.socket(socket.AF_INET, socket.SOCK_DGRAM).sendto(b'a', ('127.0.0.1', 9)))
t(lambda: socket.socket(socket.AF_INET6, socket.SOCK_STREAM))
t(lambda: socket.socketpair())
\""
    );
    let lines = |out: Output| {
        String::from_utf8_lossy(&out.stdout)
            .trim()
            .replace('\n', " ")
    };
    assert_eq!(lines(place.shell(&script)), "open open open open");
    if !henia_sandbox::support().network {
        return;
    }
    place.policy.block_network = true;
    assert_eq!(lines(place.shell(&script)), "cut cut cut open");
}

/// The wrapper stands between Henia and the command: ending it must end the command, and a
/// server the command leaves behind must live on.
#[cfg(windows)]
#[test]
fn killing_the_wrapper_kills_the_command_and_an_ended_one_leaves_its_server() {
    let place = place().unwrap();
    let start = |script: &str| {
        Command::new(EXE)
            .args([FLAG, "powershell.exe", "-NoProfile", "-Command", script])
            .current_dir(plain(&place.project))
            .env(POLICY_VAR, serde_json::to_string(&place.policy).unwrap())
            .spawn()
            .unwrap()
    };
    let alive = |file: &str| {
        let read = || fs::read_to_string(place.project.join(file)).unwrap_or_default();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
        while read().trim().is_empty() && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        std::thread::sleep(std::time::Duration::from_millis(700));
        let pid = read().trim().to_string();
        assert!(!pid.is_empty());
        let out = Command::new("tasklist")
            .args(["/NH", "/FO", "CSV", "/FI", &format!("PID eq {pid}")])
            .output()
            .unwrap();
        (
            String::from_utf8_lossy(&out.stdout).contains(&format!("\"{pid}\"")),
            pid,
        )
    };
    let mut child = start("[IO.File]::WriteAllText(\"$pwd\\one\", $pid); Start-Sleep 60");
    assert!(alive("one").0);
    child.kill().unwrap();
    child.wait().unwrap();
    assert!(!alive("one").0);

    let mut child = start(
        "$p = Start-Process -PassThru -WindowStyle Hidden powershell '-NoProfile -Command Start-Sleep 60'; \
         [IO.File]::WriteAllText(\"$pwd\\two\", $p.Id)",
    );
    child.wait().unwrap();
    let (left, pid) = alive("two");
    let _ = Command::new("taskkill").args(["/F", "/PID", &pid]).output();
    assert!(left);
}
