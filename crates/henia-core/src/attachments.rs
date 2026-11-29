//! Files the user attaches to a message: picked, dropped or pasted. Each is saved under
//! `<data>/attachments/<session>/` and the message names its path, so any engine can read it.

use std::fs;
use std::path::{Path, PathBuf};

use base64::Engine;

/// The most one attachment may weigh, decoded.
const MAX_BYTES: usize = 25 * 1024 * 1024;

/// The folder of a session's attachments. Its files count as inside the session.
pub fn folder(data_dir: &Path, session_id: &str) -> PathBuf {
    data_dir.join("attachments").join(session_id)
}

/// A plain file name: no folders, no characters Windows refuses.
fn clean_name(name: &str) -> String {
    let base = Path::new(name.trim())
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("");
    let cleaned: String = base
        .chars()
        .map(|c| match c {
            '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*' => '_',
            c if c.is_control() => '_',
            c => c,
        })
        .collect();
    let cleaned = cleaned
        .trim_matches(|c: char| c == '.' || c == ' ')
        .to_string();
    if cleaned.is_empty() {
        "attachment".into()
    } else {
        cleaned
    }
}

/// Saves the content (base64) and answers with the path. A name in use gets a number.
pub fn save(data_dir: &Path, session_id: &str, name: &str, data: &str) -> Result<PathBuf, String> {
    if session_id.is_empty() || session_id.contains(['/', '\\', '.']) {
        return Err("The session id is not valid.".into());
    }
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(data.trim())
        .map_err(|_| "The attachment is not valid base64.".to_string())?;
    if bytes.len() > MAX_BYTES {
        return Err("The file is larger than 25 MB.".into());
    }
    let dir = folder(data_dir, session_id);
    fs::create_dir_all(&dir).map_err(|e| format!("Cannot save the attachment: {e}"))?;
    let name = clean_name(name);
    let (stem, ext) = match name.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() => (stem.to_string(), format!(".{ext}")),
        _ => (name.clone(), String::new()),
    };
    let mut path = dir.join(&name);
    let mut n = 1;
    while path.exists() {
        path = dir.join(format!("{stem}-{n}{ext}"));
        n += 1;
    }
    fs::write(&path, bytes).map_err(|e| format!("Cannot save the attachment: {e}"))?;
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saves_under_the_session_without_overwriting() {
        let dir = tempfile::tempdir().unwrap();
        let data = base64::engine::general_purpose::STANDARD.encode(b"hello");
        let a = save(dir.path(), "s1", "../../evil:name.txt", &data).unwrap();
        assert_eq!(a, folder(dir.path(), "s1").join("evil_name.txt"));
        assert_eq!(fs::read(&a).unwrap(), b"hello");
        let b = save(dir.path(), "s1", "evil_name.txt", &data).unwrap();
        assert_eq!(b.file_name().unwrap(), "evil_name-1.txt");
        assert!(save(dir.path(), "../x", "a", &data).is_err());
        assert!(save(dir.path(), "s1", "a", "not base64!").is_err());
        assert_eq!(clean_name(""), "attachment");
    }
}
