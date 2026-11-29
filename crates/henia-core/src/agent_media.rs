//! Raster content from external agents, persisted so history and remote clients agree.
use base64::Engine;
use henia_protocol::GeneratedImage;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::path::Path;

/// A read may resize or re-encode an incoming picture. Its provenance still is the
/// attachment, even when its returned bytes no longer have the original hash.
pub(crate) fn hide_attachment_read(
    project: &Path,
    data_dir: &Path,
    session: &str,
    input: &Value,
    content: &mut Vec<Value>,
) {
    let Some(given) = ["path", "file_path", "filePath", "image_path", "uri"]
        .iter()
        .find_map(|key| input[*key].as_str())
    else {
        return;
    };
    let path = reqwest::Url::parse(given)
        .ok()
        .and_then(|url| url.to_file_path().ok())
        .unwrap_or_else(|| project.join(given));
    let attached = path
        .canonicalize()
        .ok()
        .zip(
            crate::attachments::folder(data_dir, session)
                .canonicalize()
                .ok(),
        )
        .is_some_and(|(path, dir)| path.starts_with(dir));
    if attached {
        content.retain(|item| {
            let source = if item["type"] == "resource" {
                &item["resource"]
            } else {
                item
            };
            !source["mimeType"]
                .as_str()
                .is_some_and(|mime| mime.starts_with("image/"))
        });
    }
}

pub(crate) fn result(
    project: &Path,
    data_dir: &Path,
    session: &str,
    content: &[Value],
    raw: &Value,
    conversation: Option<&str>,
    text: String,
) -> Option<henia_protocol::ToolResult> {
    let videos = videos(project, data_dir, session, content, raw);
    let images = images(data_dir, session, content, raw, conversation);
    if !videos.is_empty() {
        Some(henia_protocol::ToolResult::Videos {
            videos,
            images,
            text,
        })
    } else if !images.is_empty() {
        Some(henia_protocol::ToolResult::Images {
            images,
            request: None,
        })
    } else {
        None
    }
}

pub(crate) fn images(
    data_dir: &Path,
    session: &str,
    content: &[Value],
    raw: &Value,
    conversation: Option<&str>,
) -> Vec<GeneratedImage> {
    let mut paths = Vec::new();
    for item in content {
        let source = if item["type"] == "resource" {
            &item["resource"]
        } else {
            item
        };
        let blob = source["data"].as_str().or_else(|| source["blob"].as_str());
        if source["mimeType"]
            .as_str()
            .is_some_and(|m| m.starts_with("image/"))
        {
            if let Some(blob) = blob.filter(|b| b.len() <= crate::media::MAX_BYTES * 4 / 3 + 4) {
                if let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(blob) {
                    if bytes.len() <= crate::media::MAX_BYTES {
                        if let Some((format, _, _)) = crate::media::raster(&bytes) {
                            let dir = data_dir.join("images").join(session);
                            let path =
                                dir.join(format!("acp-{:x}.{format}", Sha256::digest(&bytes)));
                            if std::fs::create_dir_all(&dir).is_ok()
                                && std::fs::write(&path, bytes).is_ok()
                            {
                                paths.push(path);
                            }
                        }
                    }
                }
            }
        }
        if let Some(uri) = source["uri"]
            .as_str()
            .filter(|uri| uri.starts_with("file://"))
        {
            if let Some(path) = reqwest::Url::parse(uri)
                .ok()
                .and_then(|url| url.to_file_path().ok())
            {
                paths.push(path);
            }
        }
    }
    // Codex's ACP adapter currently forwards only an image generation id as text.
    // Recover only that named asset from this exact Codex conversation, never another run.
    if let Some((conversation, home)) = conversation
        .zip(crate::meters::codex_home().and_then(|root| root.parent().map(Path::to_path_buf)))
    {
        let text = serde_json::to_string(&(content, raw))
            .unwrap_or_default()
            .replace("\\\"", "\"");
        paths.extend(generated_paths(&home, conversation, &text));
    }
    paths.sort();
    paths.dedup();
    let incoming = attachment_hashes(data_dir, session);
    paths
        .iter()
        .filter(|path| {
            crate::media::read(path)
                .ok()
                .is_some_and(|bytes| !incoming.contains(&Sha256::digest(bytes).to_vec()))
        })
        .filter_map(|path| crate::media::image(path))
        .collect()
}

fn attachment_hashes(data_dir: &Path, session: &str) -> std::collections::HashSet<Vec<u8>> {
    std::fs::read_dir(crate::attachments::folder(data_dir, session))
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .filter_map(|entry| crate::media::read(&entry.path()).ok())
        .map(|bytes| Sha256::digest(bytes).to_vec())
        .collect()
}

/// Extract only outputs. Input arguments and command source are never scanned.
pub(crate) fn videos(
    project: &Path,
    data_dir: &Path,
    session: &str,
    content: &[Value],
    raw: &Value,
) -> Vec<henia_protocol::GeneratedVideo> {
    let mut found = Vec::new();
    let mut budget = 512;
    for value in content.iter().chain(std::iter::once(raw)) {
        video_sources(value, &mut budget, &mut found);
    }
    let mut videos = Vec::new();
    let dir = data_dir.join("videos").join(session);
    for (source, inline, declared_mime) in found.into_iter().take(32) {
        if videos.len() >= 8 {
            break;
        }
        let path = if let Some(bytes) = inline {
            if bytes.len() as u64 > crate::media::MAX_VIDEO_BYTES {
                continue;
            }
            let Some(mime) = crate::media::video_mime(&bytes[..bytes.len().min(4096)]) else {
                continue;
            };
            let ext = if mime == "video/mp4" { "mp4" } else { "webm" };
            let path = dir.join(format!("{:x}.{ext}", Sha256::digest(&bytes)));
            if std::fs::create_dir_all(&dir).is_err() || std::fs::write(&path, bytes).is_err() {
                continue;
            }
            path
        } else if Path::new(&source).is_absolute() {
            Path::new(&source).to_path_buf()
        } else if let Ok(url) = reqwest::Url::parse(&source) {
            if matches!(url.scheme(), "http" | "https")
                && url.username().is_empty()
                && url.password().is_none()
            {
                let Some(mime) = video_extension(url.path()).or(declared_mime) else {
                    continue;
                };
                videos.push(henia_protocol::GeneratedVideo {
                    path: url.to_string(),
                    mime: mime.into(),
                });
                continue;
            }
            let Ok(path) = url.to_file_path() else {
                continue;
            };
            path
        } else {
            project.join(&source)
        };
        let Ok(mut file) = std::fs::File::open(&path) else {
            continue;
        };
        let Ok((mime, _)) = crate::media::video_info(&mut file) else {
            continue;
        };
        // Incoming attachments remain incoming even if a read tool reports their URI.
        if path
            .canonicalize()
            .ok()
            .zip(
                crate::attachments::folder(data_dir, session)
                    .canonicalize()
                    .ok(),
            )
            .is_some_and(|(path, dir)| path.starts_with(dir))
        {
            continue;
        }
        use std::io::{Read, Seek, SeekFrom};
        if file.seek(SeekFrom::Start(0)).is_err() {
            continue;
        }
        let mut bytes = Vec::new();
        if file
            .take(crate::media::MAX_VIDEO_BYTES + 1)
            .read_to_end(&mut bytes)
            .is_err()
            || bytes.len() as u64 > crate::media::MAX_VIDEO_BYTES
        {
            continue;
        }
        let ext = if mime == "video/mp4" { "mp4" } else { "webm" };
        let saved = dir.join(format!("{:x}.{ext}", Sha256::digest(&bytes)));
        if std::fs::create_dir_all(&dir).is_err() || std::fs::write(&saved, bytes).is_err() {
            continue;
        }
        videos.push(henia_protocol::GeneratedVideo {
            path: saved.display().to_string(),
            mime: mime.into(),
        });
    }
    videos.sort_by(|a, b| a.path.cmp(&b.path));
    videos.dedup_by(|a, b| a.path == b.path);
    videos.truncate(8);
    videos
}

fn video_extension(path: &str) -> Option<&'static str> {
    match path.rsplit('.').next()?.to_ascii_lowercase().as_str() {
        "mp4" | "m4v" => Some("video/mp4"),
        "webm" => Some("video/webm"),
        _ => None,
    }
}

type VideoSource = (String, Option<Vec<u8>>, Option<&'static str>);

fn video_sources(value: &Value, budget: &mut usize, out: &mut Vec<VideoSource>) {
    if *budget == 0 || out.len() >= 32 {
        return;
    }
    *budget -= 1;
    match value {
        Value::Object(fields) => {
            let declared = match fields
                .get("mimeType")
                .or_else(|| fields.get("mime_type"))
                .and_then(Value::as_str)
            {
                Some("video/mp4") => Some("video/mp4"),
                Some("video/webm") => Some("video/webm"),
                _ => None,
            };
            if fields
                .get("mimeType")
                .and_then(Value::as_str)
                .is_some_and(|m| matches!(m, "video/mp4" | "video/webm"))
            {
                if let Some(data) = fields
                    .get("data")
                    .or_else(|| fields.get("blob"))
                    .and_then(Value::as_str)
                    .filter(|s| s.len() <= crate::media::MAX_VIDEO_BYTES as usize * 4 / 3 + 4)
                {
                    let stored: usize = out
                        .iter()
                        .filter_map(|(_, bytes, _)| bytes.as_ref())
                        .map(Vec::len)
                        .sum();
                    if stored.saturating_add(data.len() / 4 * 3)
                        <= crate::media::MAX_VIDEO_BYTES as usize
                    {
                        if let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(data) {
                            out.push((String::new(), Some(bytes), declared));
                        }
                    }
                }
            }
            for (key, v) in fields {
                if matches!(
                    key.as_str(),
                    "path"
                        | "uri"
                        | "url"
                        | "file_path"
                        | "output_path"
                        | "video_url"
                        | "download_url"
                ) {
                    if let Some(s) = v.as_str().filter(|s| s.len() <= 8192) {
                        out.push((s.into(), None, declared));
                    }
                } else if !matches!(key.as_str(), "data" | "blob") {
                    video_sources(v, budget, out);
                }
            }
        }
        Value::Array(values) => {
            for v in values {
                video_sources(v, budget, out);
            }
        }
        Value::String(s) if s.len() <= 65536 => {
            if let Ok(json @ (Value::Object(_) | Value::Array(_))) =
                serde_json::from_str::<Value>(s)
            {
                video_sources(&json, budget, out);
            }
            // Quoted paths preserve spaces; bare paths cover command output and Markdown links.
            let re = regex::Regex::new(r#"(?i)["`]([^"`\r\n]+\.(?:mp4|m4v|webm))["`]|((?:https?://|file://|[A-Za-z]:[\\/]|/|\./)[^\s<>"`]+)|([^\s<>"`]+\.(?:mp4|m4v|webm))"#).expect("constant video regex");
            for c in re.captures_iter(s).take(32) {
                let source = c
                    .get(1)
                    .or_else(|| c.get(2))
                    .or_else(|| c.get(3))
                    .unwrap()
                    .as_str()
                    .trim_end_matches([')', ']', ',', '.', ';']);
                if video_extension(source.split(['?', '#']).next().unwrap_or(source)).is_some() {
                    out.push((source.into(), None, None));
                }
            }
        }
        _ => {}
    }
}

fn generated_paths(home: &Path, conversation: &str, text: &str) -> Vec<std::path::PathBuf> {
    if !safe_component(conversation) {
        return Vec::new();
    }
    let ids =
        regex::Regex::new(r#""id"\s*:\s*"(exec-[a-zA-Z0-9-]+)""#).expect("constant image id regex");
    ids.captures_iter(text)
        .filter_map(|c| c.get(1))
        .map(|id| {
            home.join("generated_images")
                .join(conversation)
                .join(format!("{}.png", id.as_str()))
        })
        .collect()
}

fn safe_component(id: &str) -> bool {
    !id.is_empty() && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn read_attachment_bytes_and_uri_do_not_become_generated_images() {
        let dir = tempfile::tempdir().unwrap();
        let png = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\0\x02\0\0\0\x03";
        let path = crate::attachments::save(
            dir.path(),
            "s",
            "input.png",
            &base64::engine::general_purpose::STANDARD.encode(png),
        )
        .unwrap();
        let uri = reqwest::Url::from_file_path(&path).unwrap().to_string();
        let input = serde_json::json!({"type":"image","mimeType":"image/png","data":base64::engine::general_purpose::STANDARD.encode(png)});
        let mut new = png.to_vec();
        new.push(1);
        let output = serde_json::json!({"type":"image","mimeType":"image/png","data":base64::engine::general_purpose::STANDARD.encode(new)});
        let result = images(
            dir.path(),
            "s",
            &[input, serde_json::json!({"uri":uri}), output],
            &Value::Null,
            None,
        );
        assert_eq!(result.len(), 1);
        assert!(!result[0].path.contains("attachments"));
    }

    #[test]
    fn videos_from_code_paths_api_resources_and_signed_urls_are_saved_and_deduplicated() {
        let project = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        let bytes = b"\0\0\0\x18ftypmp42\0\0\0\0mp42isom";
        let path = project.path().join("output with spaces.mp4");
        std::fs::write(&path, bytes).unwrap();
        let content = vec![
            serde_json::json!({"type":"text","text":format!("Saved `{}`", path.display())}),
            serde_json::json!({"type":"resource","resource":{"mimeType":"video/mp4","blob":base64::engine::general_purpose::STANDARD.encode(bytes)}}),
        ];
        let raw = serde_json::json!({"url":"https://example.org/out.webm?signature=abc", "bad":"javascript:alert(1)"});
        let got = videos(project.path(), data.path(), "s", &content, &raw);
        assert_eq!(got.len(), 2);
        let local = got.iter().find(|v| !v.path.starts_with("https:")).unwrap();
        assert_eq!(std::fs::read(&local.path).unwrap(), bytes);
        assert!(got.iter().any(|v| v.path.ends_with("?signature=abc")));
        std::fs::write(&path, b"not a video").unwrap();
        assert!(videos(
            project.path(),
            data.path(),
            "s",
            &[],
            &serde_json::json!({"path":path})
        )
        .is_empty());
    }
    #[test]
    fn inline_images_are_saved_and_replayable_but_not_svg_or_broken_data() {
        let dir = tempfile::tempdir().unwrap();
        let png = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\0\x02\0\0\0\x03";
        let data = base64::engine::general_purpose::STANDARD.encode(png);
        let content = vec![serde_json::json!({"type":"image","mimeType":"image/png","data":data})];
        let got = images(dir.path(), "session", &content, &Value::Null, None);
        assert_eq!(got.len(), 1);
        assert_eq!((got[0].width, got[0].height), (2, 3));
        assert!(crate::media::data_url(Path::new(&got[0].path))
            .unwrap()
            .starts_with("data:image/png;base64,"));
        assert_eq!(
            images(dir.path(), "session", &content, &Value::Null, None),
            got
        );
        assert!(images(
            dir.path(),
            "session",
            &[serde_json::json!({"type":"image","mimeType":"image/svg+xml","data":"PHN2Zz4="})],
            &Value::Null,
            None
        )
        .is_empty());
        assert!(!safe_component("../another-session"));
    }
    #[test]
    fn a_codex_image_id_stays_in_its_own_conversation() {
        let home = Path::new("codex-home");
        let text = r#"{"id":"exec-123-456"} Revised prompt: falcon"#;
        assert_eq!(
            generated_paths(home, "conversation-1", text),
            vec![home.join("generated_images/conversation-1/exec-123-456.png")]
        );
        assert!(generated_paths(home, "../conversation-2", text).is_empty());
        assert!(generated_paths(home, "conversation-1", r#"{"id":"../secret"}"#).is_empty());
    }
}
