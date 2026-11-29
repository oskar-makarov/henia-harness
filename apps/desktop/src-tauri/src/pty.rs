//! The user's own terminals: a shell in a pseudo-terminal, started in the project folder.
//! They belong to the person at this computer: the shell runs them, the core and the
//! agent never see them, and the phone (which only reaches the core through the relay)
//! cannot open one.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::path::Path;
use std::sync::Mutex;

use portable_pty::{native_pty_system, Child, CommandBuilder, MasterPty, PtySize};
use serde::Serialize;
use tauri::ipc::{Channel, InvokeResponseBody};
use tauri::Manager;

struct Term {
    master: Box<dyn MasterPty + Send>,
    writer: Box<dyn Write + Send>,
    child: Box<dyn Child + Send + Sync>,
}

#[derive(Default)]
pub struct Terminals {
    next: Mutex<u32>,
    open: Mutex<HashMap<u32, Term>>,
}

impl Terminals {
    /// Ends every shell, when the app quits.
    pub fn close_all(&self) {
        if let Ok(mut open) = self.open.lock() {
            for (_, mut t) in open.drain() {
                end(&mut t);
            }
        }
    }
}

#[derive(Clone, Serialize)]
pub struct ShellChoice {
    id: &'static str,
    available: bool,
}

/// The shell for an id from Settings: on Windows PowerShell, cmd or Git Bash; elsewhere
/// the user's login shell.
pub fn shell_command(id: &str) -> Result<CommandBuilder, String> {
    #[cfg(target_os = "windows")]
    {
        let mut cmd = match id {
            "cmd" => CommandBuilder::new("cmd.exe"),
            "gitbash" => {
                let bash = git_bash().ok_or("Git Bash is not installed.")?;
                let mut c = CommandBuilder::new(bash);
                c.args(["--login", "-i"]);
                c
            }
            _ => {
                let mut c = CommandBuilder::new("powershell.exe");
                c.arg("-NoLogo");
                c
            }
        };
        cmd.env("TERM", "xterm-256color");
        Ok(cmd)
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = id;
        let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/sh".into());
        let mut cmd = CommandBuilder::new(shell);
        cmd.arg("-l");
        cmd.env("TERM", "xterm-256color");
        Ok(cmd)
    }
}

#[cfg(target_os = "windows")]
fn git_bash() -> Option<std::path::PathBuf> {
    ["ProgramFiles", "ProgramW6432", "LOCALAPPDATA"]
        .iter()
        .filter_map(|v| std::env::var(v).ok())
        .flat_map(|base| {
            [
                Path::new(&base).join("Git").join("bin").join("bash.exe"),
                Path::new(&base)
                    .join("Programs")
                    .join("Git")
                    .join("bin")
                    .join("bash.exe"),
            ]
        })
        .find(|p| p.is_file())
}

/// The shells this computer offers.
#[tauri::command]
pub fn pty_shells() -> Vec<ShellChoice> {
    #[cfg(target_os = "windows")]
    return vec![
        ShellChoice {
            id: "powershell",
            available: true,
        },
        ShellChoice {
            id: "cmd",
            available: true,
        },
        ShellChoice {
            id: "gitbash",
            available: git_bash().is_some(),
        },
    ];
    #[cfg(not(target_os = "windows"))]
    return vec![ShellChoice {
        id: "default",
        available: true,
    }];
}

fn size(cols: u16, rows: u16) -> PtySize {
    PtySize {
        rows: rows.clamp(2, 500),
        cols: cols.clamp(10, 1000),
        pixel_width: 0,
        pixel_height: 0,
    }
}

/// Starts a shell in `cwd`; its output arrives on `output` as raw bytes. Returns its id.
#[tauri::command]
pub fn pty_open(
    app: tauri::AppHandle,
    cwd: String,
    shell: String,
    cols: u16,
    rows: u16,
    output: Channel<InvokeResponseBody>,
) -> Result<u32, String> {
    let dir = Path::new(&cwd);
    if !dir.is_dir() {
        return Err("The folder does not exist.".into());
    }
    let pair = native_pty_system()
        .openpty(size(cols, rows))
        .map_err(|e| format!("Henia cannot open a terminal: {e}"))?;
    let mut cmd = shell_command(&shell)?;
    cmd.cwd(dir);
    // What the shell starts carries Henia's marker, so a crash leaves nothing unfound.
    let (marker, owner) = henia_core::process::owner_marker();
    cmd.env(marker, owner);
    let child = pair
        .slave
        .spawn_command(cmd)
        .map_err(|e| format!("The shell did not start: {e}"))?;
    drop(pair.slave);
    if let Some(pid) = child.process_id() {
        henia_core::process::register(pid, henia_core::process::Kind::Terminal, &shell);
    }
    let mut reader = pair.master.try_clone_reader().map_err(|e| e.to_string())?;
    let writer = pair.master.take_writer().map_err(|e| e.to_string())?;
    let terminals = app.state::<Terminals>();
    let id = {
        let mut next = terminals.next.lock().map_err(|e| e.to_string())?;
        *next += 1;
        *next
    };
    terminals.open.lock().map_err(|e| e.to_string())?.insert(
        id,
        Term {
            master: pair.master,
            writer,
            child,
        },
    );
    std::thread::spawn(move || {
        let mut buf = [0u8; 16 * 1024];
        loop {
            match reader.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    if output
                        .send(InvokeResponseBody::Raw(buf[..n].to_vec()))
                        .is_err()
                    {
                        break;
                    }
                }
            }
        }
        // An empty message: the shell has ended.
        let _ = output.send(InvokeResponseBody::Raw(Vec::new()));
    });
    Ok(id)
}

#[tauri::command]
pub fn pty_write(
    terminals: tauri::State<'_, Terminals>,
    id: u32,
    data: String,
) -> Result<(), String> {
    let mut open = terminals.open.lock().map_err(|e| e.to_string())?;
    let t = open.get_mut(&id).ok_or("The terminal is closed.")?;
    t.writer
        .write_all(data.as_bytes())
        .map_err(|e| e.to_string())?;
    t.writer.flush().map_err(|e| e.to_string())
}

#[tauri::command]
pub fn pty_resize(
    terminals: tauri::State<'_, Terminals>,
    id: u32,
    cols: u16,
    rows: u16,
) -> Result<(), String> {
    let open = terminals.open.lock().map_err(|e| e.to_string())?;
    let t = open.get(&id).ok_or("The terminal is closed.")?;
    t.master.resize(size(cols, rows)).map_err(|e| e.to_string())
}

#[tauri::command]
pub fn pty_close(terminals: tauri::State<'_, Terminals>, id: u32) {
    if let Ok(mut open) = terminals.open.lock() {
        if let Some(mut t) = open.remove(&id) {
            end(&mut t);
        }
    }
}

/// Ends the shell with everything started in it.
fn end(t: &mut Term) {
    if let Some(pid) = t.child.process_id() {
        let _ = henia_core::process::stop(pid);
    }
    let _ = t.child.kill();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_stay_in_bounds() {
        let s = size(0, 0);
        assert_eq!((s.cols, s.rows), (10, 2));
        let s = size(5000, 5000);
        assert_eq!((s.cols, s.rows), (1000, 500));
    }

    #[test]
    fn a_shell_runs_in_a_pty_and_answers() {
        let pair = native_pty_system().openpty(size(80, 24)).unwrap();
        #[cfg(target_os = "windows")]
        let mut cmd = shell_command("cmd").unwrap();
        #[cfg(not(target_os = "windows"))]
        let mut cmd = CommandBuilder::new("/bin/sh");
        cmd.cwd(std::env::temp_dir());
        let mut child = pair.slave.spawn_command(cmd).unwrap();
        drop(pair.slave);
        let mut reader = pair.master.try_clone_reader().unwrap();
        let mut writer = pair.master.take_writer().unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut all = Vec::new();
            let mut buf = [0u8; 4096];
            while let Ok(n) = reader.read(&mut buf) {
                if n == 0 {
                    break;
                }
                all.extend_from_slice(&buf[..n]);
                if String::from_utf8_lossy(&all).contains("henia-pty-ok") {
                    let _ = tx.send(true);
                    return;
                }
            }
            let _ = tx.send(false);
        });
        // ConPTY first asks where the cursor is and draws nothing until a terminal answers,
        // as xterm.js does in the window.
        writer.write_all(b"[1;1R").unwrap();
        writer.write_all(b"echo henia-pty-ok\r").unwrap();
        writer.flush().unwrap();
        let ok = rx
            .recv_timeout(std::time::Duration::from_secs(20))
            .unwrap_or(false);
        let _ = child.kill();
        assert!(ok, "no output from the shell");
    }
}
