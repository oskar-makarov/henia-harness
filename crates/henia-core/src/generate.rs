//! The generation role: images from a provider's `POST /image/generate`, saved as files.

use std::path::Path;
use std::time::Instant;

use base64::Engine;
use henia_protocol::{GeneratedImage, GenerationSettings, RawRequest, ToolResult};
use henia_provider::ToolDef;
use serde_json::{json, Value};

use crate::app::Shared;
use crate::store::Store;
use crate::tools::{Tool, ToolCtx, ToolFuture, ToolKind};

pub const NAME: &str = "generate_image";
pub const PURPOSE: &str = "image generation";
const SETTINGS: &str = "generation_settings";

pub const NO_PROVIDER: &str = "Henia has no image generation model set up. Hand this to an \
external agent that can make images, with the delegate tool, or tell the user to add a provider \
with the generation role and choose a default generation model in the settings.";

pub fn settings(store: &Store) -> GenerationSettings {
    store
        .json_setting(SETTINGS)
        .ok()
        .flatten()
        .unwrap_or_default()
}

pub fn save_settings(store: &Store, settings: &GenerationSettings) -> Result<(), String> {
    store.set_json_setting(SETTINGS, settings)
}

pub fn def() -> ToolDef {
    ToolDef {
        name: NAME.into(),
        description: "Generate images from a text prompt with the generation model from the \
                      settings. Images are saved in the session's data folder, or in `folder` \
                      inside the project (an edit)."
            .into(),
        parameters: json!({
            "type": "object",
            "properties": {
                "prompt": { "type": "string" },
                "width": { "type": "integer" },
                "height": { "type": "integer" },
                "aspect_ratio": { "type": "string", "description": "Such as 16:9, instead of width and height." },
                "variants": { "type": "integer", "minimum": 1, "maximum": 4 },
                "format": { "type": "string", "enum": ["webp", "png", "jpeg"] },
                "folder": { "type": "string", "description": "A folder inside the project." }
            },
            "required": ["prompt"]
        }),
    }
}

/// Stands for the saving of images into the project, so that it is permitted like an edit.
pub struct SaveImages;

impl Tool for SaveImages {
    fn name(&self) -> &str {
        NAME
    }
    fn description(&self) -> &str {
        ""
    }
    fn parameters(&self) -> Value {
        Value::Null
    }
    fn kind(&self) -> ToolKind {
        ToolKind::Edit
    }
    fn call<'a>(&'a self, _ctx: &'a ToolCtx, _args: Value) -> ToolFuture<'a> {
        Box::pin(async { Err("Not a tool of its own.".to_string()) })
    }
}

/// The size to ask for: `width` and `height`, or the shape of `aspect_ratio` with the long
/// side at 1024, or a square.
fn size(args: &Value) -> Result<(u32, u32, Option<String>), String> {
    let number = |key: &str| args[key].as_u64().map(|n| n as u32);
    if let (Some(width), Some(height)) = (number("width"), number("height")) {
        if !(64..=4096).contains(&width) || !(64..=4096).contains(&height) {
            return Err("Width and height must be between 64 and 4096.".into());
        }
        return Ok((width, height, None));
    }
    let Some(ratio) = args["aspect_ratio"].as_str() else {
        return Ok((1024, 1024, None));
    };
    let parts = ratio
        .split_once(':')
        .and_then(|(w, h)| Some((w.trim().parse::<u32>().ok()?, h.trim().parse::<u32>().ok()?)))
        .filter(|(w, h)| *w > 0 && *h > 0)
        .ok_or("aspect_ratio must look like 16:9.")?;
    let (w, h) = parts;
    let (width, height) = if w >= h {
        (1024, 1024 * h / w)
    } else {
        (1024 * w / h, 1024)
    };
    Ok((width, height, Some(ratio.trim().to_string())))
}

/// Asks the provider and saves the images in `folder`.
pub(crate) async fn generate(
    shared: &Shared,
    session_id: &str,
    args: &Value,
    folder: &Path,
) -> Result<ToolResult, String> {
    let settings = settings(&shared.store);
    let (Some(provider_id), Some(model)) = (settings.provider_id, settings.model) else {
        return Ok(ToolResult::Text {
            text: NO_PROVIDER.into(),
        });
    };
    let prompt = args["prompt"]
        .as_str()
        .filter(|p| !p.trim().is_empty())
        .ok_or("A prompt is needed.")?;
    let (width, height, aspect_ratio) = size(args)?;
    let variants = args["variants"].as_u64().unwrap_or(1).clamp(1, 4);
    let format = match args["format"].as_str().unwrap_or("webp") {
        f @ ("webp" | "png" | "jpeg") => f.to_string(),
        other => return Err(format!("Unknown format `{other}`: use webp, png or jpeg.")),
    };
    let mut body = json!({
        "model": model,
        "prompt": prompt,
        "variants": variants,
        "format": format,
    });
    match &aspect_ratio {
        Some(ratio) => body["aspect_ratio"] = json!(ratio),
        None => {
            body["width"] = json!(width);
            body["height"] = json!(height);
        }
    }
    let (provider, has_key) = shared.provider(&provider_id)?;
    // Venice blurs some images unless told otherwise: the choice is always in the request.
    if provider.kind() == henia_protocol::ProviderKind::Venice {
        body["safe_mode"] = json!(settings.venice_safe_mode.unwrap_or(true));
    }
    let mut headers = vec![("Content-Type".to_string(), "application/json".to_string())];
    if has_key {
        headers.push(("Authorization".to_string(), "Bearer ********".to_string()));
    }
    let request = RawRequest {
        url: provider.image_url(),
        headers,
        body: serde_json::to_string_pretty(&body).unwrap_or_default(),
    };
    let started = Instant::now();
    let answer = provider.generate_image(&body).await;
    let (answer, blurred) = match answer {
        Ok(answer) => answer,
        Err(e) => return Err(format!("The image provider failed: {e:?}")),
    };
    let elapsed_ms = started.elapsed().as_millis() as u64;
    let encoded: Vec<&str> = answer["images"]
        .as_array()
        .map(|a| a.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    if encoded.is_empty() {
        return Err("The provider returned no images.".into());
    }
    // The cost of the whole set when the provider says it. The price list has no price per
    // image, so otherwise it is unknown, never zero.
    let total = answer["cost"]
        .as_f64()
        .or_else(|| answer["cost"]["usd"].as_f64());
    shared.record_usage(henia_protocol::UsageRecord {
        at: crate::now_ms(),
        session_id: session_id.to_string(),
        engine: format!("provider:{provider_id}"),
        model: Some(model.clone()),
        input_tokens: 0,
        output_tokens: 0,
        reasoning_tokens: 0,
        cached_tokens: 0,
        cost_usd: total,
        cost_source: if total.is_some() {
            henia_protocol::CostSource::Provider
        } else {
            henia_protocol::CostSource::Unknown
        },
        schedule_id: None,
        purpose: Some(PURPOSE.into()),
        ..Default::default()
    });
    let cost = total.map(|c| c / encoded.len() as f64);
    std::fs::create_dir_all(folder).map_err(|e| format!("Cannot create the folder: {e}"))?;
    let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S");
    let mut images = Vec::new();
    for (i, data) in encoded.iter().enumerate() {
        let data = data.rsplit_once("base64,").map_or(*data, |(_, d)| d);
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(data.trim())
            .map_err(|e| format!("The provider sent an image that is not base64: {e}"))?;
        let extension = if format == "jpeg" { "jpg" } else { &format };
        // Never over an existing file.
        let mut n = i + 1;
        let path = loop {
            let path = folder.join(format!("image-{stamp}-{n}.{extension}"));
            if !path.exists() {
                break path;
            }
            n += encoded.len();
        };
        std::fs::write(&path, bytes).map_err(|e| format!("Cannot save the image: {e}"))?;
        images.push(GeneratedImage {
            path: path.display().to_string(),
            provider_id: provider_id.clone(),
            model: model.clone(),
            width,
            height,
            format: format.clone(),
            elapsed_ms,
            cost_usd: cost,
            blurred,
        });
    }
    Ok(ToolResult::Images {
        images,
        request: Some(request),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes() {
        assert_eq!(size(&json!({})).unwrap(), (1024, 1024, None));
        assert_eq!(
            size(&json!({ "width": 640, "height": 480 })).unwrap(),
            (640, 480, None)
        );
        assert_eq!(
            size(&json!({ "aspect_ratio": "16:9" })).unwrap(),
            (1024, 576, Some("16:9".into()))
        );
        assert_eq!(
            size(&json!({ "aspect_ratio": "9:16" })).unwrap(),
            (576, 1024, Some("9:16".into()))
        );
        assert!(size(&json!({ "aspect_ratio": "wide" })).is_err());
        assert!(size(&json!({ "width": 10, "height": 10 })).is_err());
    }
}
