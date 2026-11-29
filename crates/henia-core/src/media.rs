//! Bounded raster media from tools, available to desktop and paired clients alike.
use base64::Engine;
use henia_protocol::GeneratedImage;
use serde_json::Value;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

pub const MAX_BYTES: usize = 20 * 1024 * 1024;
pub const MAX_VIDEO_BYTES: u64 = 64 * 1024 * 1024;
pub const MAX_CHUNK: u32 = 256 * 1024;

pub fn video_mime(head: &[u8]) -> Option<&'static str> {
    if head.len() >= 12
        && &head[4..8] == b"ftyp"
        && matches!(
            &head[8..12],
            b"isom" | b"iso2" | b"mp41" | b"mp42" | b"avc1" | b"M4V " | b"dash"
        )
    {
        Some("video/mp4")
    } else if head.starts_with(b"\x1a\x45\xdf\xa3") && head.windows(4).any(|b| b == b"webm") {
        Some("video/webm")
    } else {
        None
    }
}

pub fn video_info(file: &mut std::fs::File) -> Result<(&'static str, u64), String> {
    let meta = file.metadata().map_err(|e| e.to_string())?;
    if !meta.is_file() || meta.len() > MAX_VIDEO_BYTES {
        return Err("Video must be a file of at most 64 MiB.".into());
    }
    let mut head = [0; 4096];
    let len = file.read(&mut head).map_err(|e| e.to_string())?;
    let mime = video_mime(&head[..len]).ok_or("Only MP4 and WebM video are supported.")?;
    Ok((mime, meta.len()))
}

pub fn chunk(
    path: &Path,
    offset: u64,
    length: u32,
) -> Result<henia_protocol::ResponseData, String> {
    if length == 0 || length > MAX_CHUNK {
        return Err("Media chunk must contain 1 to 262144 bytes.".into());
    }
    let mut file = std::fs::File::open(path).map_err(|e| e.to_string())?;
    let meta = file.metadata().map_err(|e| e.to_string())?;
    if !meta.is_file() || meta.len() > MAX_VIDEO_BYTES {
        return Err("Media must be a file of at most 64 MiB.".into());
    }
    let total_size = meta.len();
    let mut head = [0; 4096];
    let count = file.read(&mut head).map_err(|e| e.to_string())?;
    let mime = file_mime(path, &head[..count]);
    if offset > total_size {
        return Err("Media offset exceeds the file size.".into());
    }
    file.seek(SeekFrom::Start(offset))
        .map_err(|e| e.to_string())?;
    let mut bytes = vec![0; (total_size - offset).min(u64::from(length)) as usize];
    file.read_exact(&mut bytes).map_err(|e| e.to_string())?;
    Ok(henia_protocol::ResponseData::MediaData {
        data: base64::engine::general_purpose::STANDARD.encode(bytes),
        mime: mime.into(),
        total_size,
    })
}

fn file_mime(path: &Path, head: &[u8]) -> &'static str {
    if let Some(mime) = video_mime(head) {
        return mime;
    }
    if let Some((format, _, _)) = raster(head) {
        return match format {
            "png" => "image/png",
            "jpeg" => "image/jpeg",
            "gif" => "image/gif",
            _ => "image/webp",
        };
    }
    match path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase()
        .as_str()
    {
        "pdf" if head.starts_with(b"%PDF-") => "application/pdf",
        "txt" | "log" | "csv" => "text/plain",
        "md" | "markdown" => "text/markdown",
        "html" | "htm" => "text/html",
        "svg" => "image/svg+xml",
        "json" => "application/json",
        _ => "application/octet-stream",
    }
}

pub fn raster(bytes: &[u8]) -> Option<(&'static str, u32, u32)> {
    if bytes.len() >= 24 && bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        return Some((
            "png",
            u32::from_be_bytes(bytes[16..20].try_into().ok()?),
            u32::from_be_bytes(bytes[20..24].try_into().ok()?),
        ));
    }
    if bytes.len() >= 10 && bytes.starts_with(b"GIF8") {
        return Some((
            "gif",
            u16::from_le_bytes(bytes[6..8].try_into().ok()?) as u32,
            u16::from_le_bytes(bytes[8..10].try_into().ok()?) as u32,
        ));
    }
    if bytes.starts_with(&[255, 216, 255]) {
        return Some(("jpeg", 0, 0));
    }
    if bytes.len() >= 12 && bytes.starts_with(b"RIFF") && &bytes[8..12] == b"WEBP" {
        return Some(("webp", 0, 0));
    }
    None
}

pub fn read(path: &Path) -> Result<Vec<u8>, String> {
    let file = std::fs::File::open(path).map_err(|e| e.to_string())?;
    let metadata = file.metadata().map_err(|e| e.to_string())?;
    if !metadata.is_file() || metadata.len() > MAX_BYTES as u64 {
        return Err("The picture is not a file or exceeds 20 MB.".into());
    }
    let mut bytes = Vec::new();
    file.take(MAX_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    if bytes.len() > MAX_BYTES || raster(&bytes).is_none() {
        return Err("Only PNG, JPEG, WebP and GIF pictures are shown.".into());
    }
    Ok(bytes)
}

pub fn data_url(path: &Path) -> Result<String, String> {
    let bytes = read(path)?;
    let (format, _, _) = raster(&bytes).ok_or("Not a picture")?;
    Ok(format!(
        "data:image/{format};base64,{}",
        base64::engine::general_purpose::STANDARD.encode(bytes)
    ))
}

pub fn image(path: &Path) -> Option<GeneratedImage> {
    let bytes = read(path).ok()?;
    let (format, width, height) = raster(&bytes)?;
    Some(GeneratedImage {
        path: path.display().to_string(),
        provider_id: "agent".into(),
        model: "".into(),
        width,
        height,
        format: format.into(),
        elapsed_ms: 0,
        cost_usd: None,
        blurred: false,
    })
}

/// Only paths already exposed in a result can be requested from a paired client.
pub fn references(value: &Value, path: &str) -> bool {
    match value {
        Value::Object(fields) => fields.iter().any(|(k, v)| {
            ((k == "path" || k == "frame_path") && v.as_str() == Some(path)) || references(v, path)
        }),
        Value::Array(values) => values.iter().any(|v| references(v, path)),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn bounded_chunks_preserve_bytes_and_reject_invalid_ranges_and_large_files() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("clip.mp4");
        let mut bytes = b"\0\0\0\x18ftypmp42\0\0\0\0mp42isom".to_vec();
        bytes.resize(MAX_CHUNK as usize + 13, 42);
        std::fs::write(&path, &bytes).unwrap();
        let mut got = Vec::new();
        for offset in [0, u64::from(MAX_CHUNK)] {
            let henia_protocol::ResponseData::MediaData {
                data,
                mime,
                total_size,
            } = chunk(&path, offset, MAX_CHUNK).unwrap()
            else {
                panic!("media");
            };
            assert_eq!(mime, "video/mp4");
            assert_eq!(total_size, bytes.len() as u64);
            got.extend(
                base64::engine::general_purpose::STANDARD
                    .decode(data)
                    .unwrap(),
            );
        }
        assert_eq!(got, bytes);
        assert!(chunk(&path, 0, MAX_CHUNK + 1).is_err());
        assert!(chunk(&path, 0, 0).is_err());
        assert!(chunk(&path, bytes.len() as u64 + 1, 1).is_err());
        std::fs::OpenOptions::new()
            .write(true)
            .open(&path)
            .unwrap()
            .set_len(MAX_VIDEO_BYTES + 1)
            .unwrap();
        assert!(chunk(&path, 0, 1).is_err());
    }

    #[test]
    fn file_bytes_are_returned_unchanged_with_passive_mime_hints() {
        let dir = tempfile::tempdir().unwrap();
        for (name, bytes, mime) in [
            ("a.pdf", b"%PDF-1.7".as_slice(), "application/pdf"),
            ("a.md", b"# hello".as_slice(), "text/markdown"),
            (
                "a.docx",
                b"PK\x03\x04".as_slice(),
                "application/octet-stream",
            ),
        ] {
            let path = dir.path().join(name);
            std::fs::write(&path, bytes).unwrap();
            let henia_protocol::ResponseData::MediaData {
                data, mime: actual, ..
            } = chunk(&path, 0, MAX_CHUNK).unwrap()
            else {
                panic!("media");
            };
            assert_eq!(actual, mime);
            assert_eq!(
                base64::engine::general_purpose::STANDARD
                    .decode(data)
                    .unwrap(),
                bytes
            );
        }
        assert!(video_mime(b"not a movie.mp4").is_none());
    }
    #[test]
    fn references_cover_nested_widget_shots_but_not_unrelated_strings() {
        let path = "C:/data/image.png";
        for value in [
            serde_json::json!({"kind":"images","images":[{"path":path}]}),
            serde_json::json!({"kind":"ui_check","shots":[{"frame_path":path}]}),
            serde_json::json!({"kind":"app_view","frame_path":path}),
        ] {
            assert!(references(&value, path));
        }
        assert!(!references(&serde_json::json!({"text":path}), path));
    }
}
