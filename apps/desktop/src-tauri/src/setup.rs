//! What the first run needs from the desktop: a link opened in the user's browser, a
//! terminal with an agent's own CLI for its sign-in, and a small sample project to try
//! Henia on without touching the user's files.

use std::path::PathBuf;
use std::process::Command;

/// Opens a web address in the default browser: a link in a conversation, a page for keys.
#[tauri::command]
pub fn open_url(url: String) -> Result<(), String> {
    let web = url.starts_with("https://") || url.starts_with("http://");
    if !web
        || url
            .chars()
            .any(|c| c.is_whitespace() || c.is_control() || c == '"')
    {
        return Err("Only web addresses open.".into());
    }
    #[cfg(target_os = "windows")]
    let result = henia_core::process::spawn_detached(
        Command::new("rundll32").args(["url.dll,FileProtocolHandler", &url]),
        0,
    );
    #[cfg(target_os = "macos")]
    let result = henia_core::process::spawn_detached(Command::new("open").arg(&url), 0);
    #[cfg(all(unix, not(target_os = "macos")))]
    let result = henia_core::process::spawn_detached(Command::new("xdg-open").arg(&url), 0);
    result.map(|_| ()).map_err(|e| e.to_string())
}

/// Opens a terminal running an agent's own sign-in, for agents Henia cannot sign in to in
/// the background. Henia never sees those credentials. The agent is named by its id; the
/// program and its arguments come from the core's list of known agents.
#[tauri::command]
pub fn open_terminal(agent: String) -> Result<(), String> {
    let agents = henia_core::agents::Agents::new(
        &std::env::temp_dir(),
        henia_core::agents::SearchPath::system(),
    );
    let (program, args) = agents.terminal_sign_in(&agent)?;
    #[cfg(target_os = "windows")]
    let result = {
        use std::os::windows::process::CommandExt;
        // A new console of its own: cmd keeps it open after the sign-in so its last words
        // stay readable. The whole line is quoted once more for `cmd /K`.
        let line = std::iter::once(program.display().to_string())
            .chain(args)
            .map(|word| format!("\"{word}\""))
            .collect::<Vec<_>>()
            .join(" ");
        let mut command = Command::new("cmd");
        command.raw_arg(format!("/K \"{line}\""));
        // CREATE_NEW_CONSOLE
        henia_core::process::spawn_detached(&mut command, 0x0000_0010)
    };
    #[cfg(target_os = "macos")]
    let result = {
        let line = std::iter::once(program.display().to_string())
            .chain(args)
            .map(|word| format!("'{}'", word.replace('\'', "'\\''")))
            .collect::<Vec<_>>()
            .join(" ");
        let script = format!(
            "tell application \"Terminal\" to do script \"{}\"",
            line.replace('\\', "\\\\").replace('"', "\\\"")
        );
        henia_core::process::spawn_detached(Command::new("osascript").args(["-e", &script]), 0)
    };
    #[cfg(all(unix, not(target_os = "macos")))]
    let result = henia_core::process::spawn_detached(
        Command::new("x-terminal-emulator")
            .arg("-e")
            .arg(&program)
            .args(&args),
        0,
    );
    result.map(|_| ()).map_err(|e| e.to_string())
}

const SAMPLE: &[(&str, &str)] = &[
    (
        "README.md",
        "# Henia sample project\n\nA tiny shopping cart to try Henia on. Nothing here touches your own files.\n\n- `cart.py`: the cart, with one bug in the discount\n- `test_cart.py`: tests, one of them fails\n\nTry: \"Run the tests and fix what fails.\"\n",
    ),
    (
        "cart.py",
        "def total(items, discount=0):\n    \"\"\"Sum of price times quantity, minus a discount in percent.\"\"\"\n    subtotal = sum(price * qty for price, qty in items)\n    return subtotal - discount  # bug: the discount is a percent\n",
    ),
    (
        "test_cart.py",
        "from cart import total\n\n\ndef test_total():\n    assert total([(2.0, 3), (1.5, 2)]) == 9.0\n\n\ndef test_discount():\n    assert total([(10.0, 1)], discount=10) == 9.0\n",
    ),
];

/// Writes the sample project into a new folder under the system temp folder.
#[tauri::command]
pub fn create_sample_project() -> Result<String, String> {
    let dir: PathBuf = std::env::temp_dir().join(format!(
        "henia-sample-{:x}",
        crate::tray::rand_token() & 0xffff_ffff
    ));
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    for (name, text) in SAMPLE {
        std::fs::write(dir.join(name), text).map_err(|e| e.to_string())?;
    }
    Ok(dir.display().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_sample_project_has_its_files() {
        let dir = PathBuf::from(create_sample_project().unwrap());
        for (name, _) in SAMPLE {
            assert!(dir.join(name).exists(), "{name}");
        }
    }

    #[test]
    fn only_plain_web_links_and_program_names_are_opened() {
        assert!(open_url("file:///C:/Windows/System32/calc.exe".into()).is_err());
        assert!(open_url("ms-settings:privacy".into()).is_err());
        assert!(open_url("https://x\" & calc".into()).is_err());
        assert!(open_terminal("claude & calc".into()).is_err());
        assert!(open_terminal("C:\\tools\\evil.exe".into()).is_err());
        assert!(open_terminal(String::new()).is_err());
    }
}
