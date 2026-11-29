//! Computer Use: experimental and off by default. Actions use fixed platform helpers;
//! the agent's text reaches them as data, never as code.

use std::path::Path;

use henia_protocol::ComputerUseStatus;
use henia_provider::ToolDef;
use serde_json::{json, Value};

use crate::store::Store;

pub const NAME: &str = "computer";
const SETTING: &str = "computer_use_enabled";
const NOT_SUPPORTED: &str = "Computer Use works only on Windows and macOS for now.";

pub fn status(store: &Store) -> ComputerUseStatus {
    let supported = cfg!(any(windows, target_os = "macos"));
    let enabled: bool = store.json_setting(SETTING).ok().flatten().unwrap_or(false);
    ComputerUseStatus {
        supported,
        enabled: supported && enabled,
        reason: (!supported).then(|| NOT_SUPPORTED.to_string()),
    }
}

pub fn set_enabled(store: &Store, enabled: bool) -> Result<ComputerUseStatus, String> {
    if enabled && !cfg!(any(windows, target_os = "macos")) {
        return Err(NOT_SUPPORTED.into());
    }
    store.set_json_setting(SETTING, &enabled)?;
    Ok(status(store))
}

pub fn def() -> ToolDef {
    ToolDef {
        name: NAME.into(),
        description: "Experimental: see the screen and use the mouse and keyboard of the user's \
                      computer. Each action asks the user. Coordinates are screen pixels of the \
                      last screenshot."
            .into(),
        parameters: json!({
            "type": "object",
            "properties": {
                "action": { "type": "string", "enum": ["screenshot", "click", "double_click", "scroll", "type", "key"] },
                "x": { "type": "integer" },
                "y": { "type": "integer" },
                "delta": { "type": "integer", "description": "scroll: positive goes up" },
                "text": { "type": "string" },
                "key": { "type": "string", "description": "Such as Enter, Tab, Escape, ctrl+c, alt+tab" }
            },
            "required": ["action"]
        }),
    }
}

/// Text for SendKeys, its special characters taken literally.
pub fn send_keys_text(text: &str) -> String {
    text.chars()
        .map(|c| match c {
            '+' | '^' | '%' | '~' | '(' | ')' | '[' | ']' | '{' | '}' => format!("{{{c}}}"),
            '\n' => "{ENTER}".to_string(),
            c => c.to_string(),
        })
        .collect()
}

/// A key such as `ctrl+shift+t` for SendKeys.
pub fn send_keys_key(key: &str) -> Result<String, String> {
    let mut parts: Vec<&str> = key.split('+').map(str::trim).collect();
    let main = parts
        .pop()
        .filter(|p| !p.is_empty())
        .ok_or("A key is needed.")?;
    let mut out = String::new();
    for modifier in parts {
        out.push_str(match modifier.to_lowercase().as_str() {
            "ctrl" | "control" => "^",
            "shift" => "+",
            "alt" => "%",
            other => return Err(format!("Unknown modifier `{other}`.")),
        });
    }
    let named = match main.to_lowercase().as_str() {
        "enter" | "return" => "{ENTER}",
        "tab" => "{TAB}",
        "escape" | "esc" => "{ESC}",
        "backspace" => "{BACKSPACE}",
        "delete" | "del" => "{DELETE}",
        "up" | "arrowup" => "{UP}",
        "down" | "arrowdown" => "{DOWN}",
        "left" | "arrowleft" => "{LEFT}",
        "right" | "arrowright" => "{RIGHT}",
        "home" => "{HOME}",
        "end" => "{END}",
        "pageup" => "{PGUP}",
        "pagedown" => "{PGDN}",
        "space" => " ",
        f if f.len() <= 3
            && f.starts_with('f')
            && f[1..].parse::<u8>().is_ok_and(|n| (1..=12).contains(&n)) =>
        {
            out.push_str(&format!("{{{}}}", f.to_uppercase()));
            return Ok(out);
        }
        _ if main.chars().count() == 1 => {
            out.push_str(&send_keys_text(&main.to_lowercase()));
            return Ok(out);
        }
        other => return Err(format!("Unknown key `{other}`.")),
    };
    out.push_str(named);
    Ok(out)
}

const MOUSE: &str = "Add-Type -Namespace HeniaCu -Name Mouse -MemberDefinition '\
[DllImport(\"user32.dll\")] public static extern bool SetCursorPos(int x, int y); \
[DllImport(\"user32.dll\")] public static extern void mouse_event(uint f, uint x, uint y, int d, int e);'; \
$x = [int]$env:HENIA_CU_X; $y = [int]$env:HENIA_CU_Y; [HeniaCu.Mouse]::SetCursorPos($x, $y) | Out-Null; ";

#[cfg(windows)]
const SCREENSHOT: &str = "Add-Type -AssemblyName System.Windows.Forms, System.Drawing; \
$b = [System.Windows.Forms.SystemInformation]::VirtualScreen; \
$bmp = New-Object System.Drawing.Bitmap $b.Width, $b.Height; \
$g = [System.Drawing.Graphics]::FromImage($bmp); \
$g.CopyFromScreen($b.Left, $b.Top, 0, 0, $bmp.Size); \
$bmp.Save($env:HENIA_CU_PATH, [System.Drawing.Imaging.ImageFormat]::Png); \
Write-Output \"$($b.Width) $($b.Height)\"";

/// The PowerShell script of an action, and the values it reads from the environment.
/// Environment variables a script reads.
pub type Env = Vec<(&'static str, String)>;

pub fn script(args: &Value) -> Result<(String, Env), String> {
    let number = |key: &str| {
        args[key]
            .as_i64()
            .map(|n| n.to_string())
            .ok_or(format!("`{key}` is needed."))
    };
    let action = args["action"].as_str().ok_or("An action is needed.")?;
    Ok(match action {
        "click" | "double_click" => {
            let clicks = if action == "click" { 1 } else { 2 };
            let mut script = MOUSE.to_string();
            for _ in 0..clicks {
                script.push_str("[HeniaCu.Mouse]::mouse_event(2, 0, 0, 0, 0); [HeniaCu.Mouse]::mouse_event(4, 0, 0, 0, 0); ");
            }
            (script, vec![("HENIA_CU_X", number("x")?), ("HENIA_CU_Y", number("y")?)])
        }
        "scroll" => (
            format!("{MOUSE}[HeniaCu.Mouse]::mouse_event(0x0800, 0, 0, [int]$env:HENIA_CU_D, 0); "),
            vec![
                ("HENIA_CU_X", number("x")?),
                ("HENIA_CU_Y", number("y")?),
                ("HENIA_CU_D", (args["delta"].as_i64().unwrap_or(-3) * 120).to_string()),
            ],
        ),
        "type" => (
            "Add-Type -AssemblyName System.Windows.Forms; [System.Windows.Forms.SendKeys]::SendWait($env:HENIA_CU_KEYS)".into(),
            vec![("HENIA_CU_KEYS", send_keys_text(args["text"].as_str().ok_or("Text is needed.")?))],
        ),
        "key" => (
            "Add-Type -AssemblyName System.Windows.Forms; [System.Windows.Forms.SendKeys]::SendWait($env:HENIA_CU_KEYS)".into(),
            vec![("HENIA_CU_KEYS", send_keys_key(args["key"].as_str().ok_or("A key is needed.")?)?)],
        ),
        "screenshot" => (String::new(), Vec::new()),
        other => return Err(format!("Unknown action `{other}`.")),
    })
}

#[cfg(windows)]
async fn powershell(script: &str, env: &[(&str, String)]) -> Result<String, String> {
    let mut command = tokio::process::Command::new("powershell");
    crate::process::hide_window(&mut command);
    command.args([
        "-NoProfile",
        "-NonInteractive",
        "-ExecutionPolicy",
        "Bypass",
        "-Command",
        script,
    ]);
    for (name, value) in env {
        command.env(name, value);
    }
    let output = command
        .output()
        .await
        .map_err(|e| format!("Cannot run PowerShell: {e}"))?;
    if !output.status.success() {
        return Err(format!(
            "The action failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

/// Runs an action, then takes a screenshot into `path`. Returns the screen's size.
pub async fn act(args: &Value, path: &Path) -> Result<(u32, u32), String> {
    #[cfg(windows)]
    {
        let (script, env) = script(args)?;
        if !script.is_empty() {
            powershell(&script, &env).await?;
            tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        }
        let size = powershell(SCREENSHOT, &[("HENIA_CU_PATH", path.display().to_string())]).await?;
        let mut numbers = size
            .split_whitespace()
            .filter_map(|n| n.parse::<u32>().ok());
        Ok((numbers.next().unwrap_or(0), numbers.next().unwrap_or(0)))
    }

    #[cfg(target_os = "macos")]
    {
        macos_act(args, path).await
    }

    #[cfg(not(any(windows, target_os = "macos")))]
    {
        let _ = (args, path);
        Err(NOT_SUPPORTED.into())
    }
}

#[cfg(target_os = "macos")]
async fn macos_act(args: &Value, path: &Path) -> Result<(u32, u32), String> {
    use std::process::Stdio;
    use tokio::io::AsyncWriteExt;
    use tokio::process::Command;

    let mut input = args.clone();
    input["path"] = json!(path.display().to_string());
    let input = serde_json::to_vec(&input).map_err(|e| e.to_string())?;
    let mut command = Command::new("swift");
    crate::process::hide_window(&mut command);
    command
        .args(["-e", include_str!("computer_macos.swift")])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let mut child = crate::process::spawn(
        &mut command,
        henia_protocol::ProcessKind::Command,
        "Computer Use",
    )
    .map_err(|e| format!("Cannot start the macOS Computer Use helper (Swift is required): {e}"))?;
    let _registration = child.id().map(RegisteredComputerHelper);
    child
        .stdin
        .take()
        .ok_or("Cannot send input to the macOS Computer Use helper.")?
        .write_all(&input)
        .await
        .map_err(|e| format!("Cannot send input to the macOS Computer Use helper: {e}"))?;
    let output = child
        .wait_with_output()
        .await
        .map_err(|e| format!("Cannot wait for the macOS Computer Use helper: {e}"))?;
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).trim().to_string());
    }
    let numbers = String::from_utf8_lossy(&output.stdout)
        .split_whitespace()
        .filter_map(|n| n.parse::<u32>().ok())
        .collect::<Vec<_>>();
    if numbers.len() < 2 {
        return Err("The macOS Computer Use helper returned no screen size.".into());
    }
    Ok((numbers[0], numbers[1]))
}

#[cfg(target_os = "macos")]
struct RegisteredComputerHelper(u32);

#[cfg(target_os = "macos")]
impl Drop for RegisteredComputerHelper {
    fn drop(&mut self) {
        crate::process::unregister(self.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_and_text_for_send_keys() {
        assert_eq!(send_keys_text("a+b {x}"), "a{+}b {{}x{}}");
        assert_eq!(send_keys_key("ctrl+c").unwrap(), "^c");
        assert_eq!(send_keys_key("alt+tab").unwrap(), "%{TAB}");
        assert_eq!(send_keys_key("Enter").unwrap(), "{ENTER}");
        assert_eq!(send_keys_key("shift+F5").unwrap(), "+{F5}");
        assert!(send_keys_key("win+r").is_err());
        // The agent's text never becomes part of the script.
        let (code, env) =
            script(&json!({ "action": "type", "text": "'; Remove-Item C:\\ -Recurse; '" }))
                .unwrap();
        assert!(!code.contains("Remove-Item"));
        assert!(env[0].1.contains("Remove-Item"));
        assert!(script(&json!({ "action": "click", "x": "1; calc", "y": 2 })).is_err());
    }

    /// Takes a real screenshot, which changes nothing. Ignored by default: a CI runner may
    /// have no desktop. Run with `cargo test -p henia-core computer -- --ignored`.
    #[cfg(windows)]
    #[tokio::test]
    #[ignore = "needs a Windows desktop session"]
    async fn a_real_screenshot_on_windows() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("screen.png");
        let (width, height) = act(&json!({ "action": "screenshot" }), &path)
            .await
            .unwrap();
        assert!(width > 0 && height > 0);
        assert!(std::fs::read(&path).unwrap().starts_with(b"\x89PNG"));
    }

    #[test]
    fn off_by_default_and_supported_platforms() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("t.db")).unwrap();
        let status = status(&store);
        assert!(!status.enabled);
        assert_eq!(status.supported, cfg!(any(windows, target_os = "macos")));
        if cfg!(any(windows, target_os = "macos")) {
            assert!(set_enabled(&store, true).unwrap().enabled);
        } else {
            assert_eq!(status.reason.as_deref(), Some(NOT_SUPPORTED));
            assert!(set_enabled(&store, true).is_err());
        }
    }

    #[test]
    fn tool_schema_lists_computer_use_actions() {
        let schema = def().parameters;
        assert_eq!(
            schema["properties"]["action"]["enum"],
            json!([
                "screenshot",
                "click",
                "double_click",
                "scroll",
                "type",
                "key"
            ])
        );
        assert_eq!(schema["required"], json!(["action"]));
        assert_eq!(schema["properties"]["x"]["type"], "integer");
        assert_eq!(schema["properties"]["text"]["type"], "string");
        assert_eq!(schema["properties"]["key"]["type"], "string");
    }
}
