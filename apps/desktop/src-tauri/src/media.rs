//! Pictures the core saved (generated images, browser and screen shots) for the window to
//! show. Only real pictures are read: the extension and the first bytes must agree.

use std::path::Path;

use base64::Engine;

const MAX_BYTES: u64 = 20 * 1024 * 1024;

fn mime_of(path: &Path, head: &[u8]) -> Option<&'static str> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    match ext.as_str() {
        "png" if head.starts_with(b"\x89PNG\r\n\x1a\n") => Some("image/png"),
        "jpg" | "jpeg" if head.starts_with(&[0xFF, 0xD8, 0xFF]) => Some("image/jpeg"),
        "webp" if head.len() >= 12 && &head[..4] == b"RIFF" && &head[8..12] == b"WEBP" => {
            Some("image/webp")
        }
        "gif" if head.starts_with(b"GIF8") => Some("image/gif"),
        _ => None,
    }
}

/// The picture as a `data:` URL.
pub fn image_data_url(path: &Path) -> Result<String, String> {
    let meta = std::fs::metadata(path).map_err(|e| e.to_string())?;
    if !meta.is_file() {
        return Err("This is not a file.".into());
    }
    if meta.len() > MAX_BYTES {
        return Err("The picture is larger than 20 MB.".into());
    }
    let bytes = std::fs::read(path).map_err(|e| e.to_string())?;
    let mime = mime_of(path, &bytes[..bytes.len().min(16)])
        .ok_or("Only PNG, JPEG, WebP and GIF pictures are shown.")?;
    Ok(format!(
        "data:{mime};base64,{}",
        base64::engine::general_purpose::STANDARD.encode(&bytes)
    ))
}

#[tauri::command]
pub async fn read_image(path: String) -> Result<String, String> {
    image_data_url(Path::new(&path))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str, bytes: &[u8]) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("henia-media-{:x}", crate::tray::rand_token()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(name);
        std::fs::write(&path, bytes).unwrap();
        path
    }

    #[test]
    fn a_real_png_comes_back_as_a_data_url() {
        let path = temp("a.png", b"\x89PNG\r\n\x1a\nrest");
        assert!(image_data_url(&path)
            .unwrap()
            .starts_with("data:image/png;base64,iVBORw0K"));
    }

    #[test]
    fn other_files_are_refused_even_when_named_as_pictures() {
        assert!(image_data_url(&temp("notes.txt", b"secret")).is_err());
        assert!(image_data_url(&temp("fake.png", b"secret text")).is_err());
        assert!(image_data_url(&temp("noext", b"\x89PNG\r\n\x1a\n")).is_err());
        assert!(image_data_url(Path::new("C:/no/such/file.png")).is_err());
    }
}
