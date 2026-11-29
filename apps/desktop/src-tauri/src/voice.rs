//! Dictation. The window records the microphone and sends 16 kHz mono samples here; they
//! are turned into text on this computer with whisper.cpp, or by an OpenAI-compatible
//! `/audio/transcriptions` endpoint when the user chose that.
//!
//! No model ships with the app. The first dictation offers one to download into the data
//! folder (next to the app in portable mode); its size is shown first and its SHA-256 is
//! checked before it is used. The API key, when there is one, lives in the same secret
//! store as the provider keys and is never sent back to the window.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::StreamExt;
use henia_core::data::{DataDir, Secrets};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tauri::{AppHandle, Emitter, Manager};
use tokio::io::AsyncWriteExt;

/// A model the user may download. Sizes and hashes are those of the files published in
/// huggingface.co/ggerganov/whisper.cpp.
pub struct ModelSpec {
    pub id: &'static str,
    pub file: &'static str,
    pub size: u64,
    pub sha256: &'static str,
}

pub const MODELS: &[ModelSpec] = &[
    ModelSpec {
        id: "base",
        file: "ggml-base-q5_1.bin",
        size: 59_707_625,
        sha256: "422f1ae452ade6f30a004d7e5c6a43195e4433bc370bf23fac9cc591f01a8898",
    },
    ModelSpec {
        id: "small",
        file: "ggml-small-q5_1.bin",
        size: 190_085_487,
        sha256: "ae85e4a935d7a567bd102fe55afc16bb595bdb618e11b2fc7591bc08120411bb",
    },
];

const MODEL_URL: &str = "https://huggingface.co/ggerganov/whisper.cpp/resolve/main/";
const KEY_NAME: &str = "voice:transcription-api";
const SAMPLE_RATE: usize = 16_000;
/// Ten minutes of speech at most in one dictation.
const MAX_SAMPLES: usize = SAMPLE_RATE * 600;

#[derive(Clone, Serialize, Deserialize, PartialEq, Eq, Debug)]
#[serde(rename_all = "snake_case")]
pub enum Engine {
    Local,
    Api,
}

#[derive(Clone, Serialize, Deserialize, Debug)]
pub struct VoiceSettings {
    pub engine: Engine,
    pub model: String,
    /// `auto`, or a language code such as `en` or `ru`.
    pub language: String,
    pub api_base_url: String,
    pub api_model: String,
}

impl Default for VoiceSettings {
    fn default() -> Self {
        Self {
            engine: if local_supported() {
                Engine::Local
            } else {
                Engine::Api
            },
            model: "base".into(),
            language: "auto".into(),
            api_base_url: "https://api.openai.com/v1".into(),
            api_model: "whisper-1".into(),
        }
    }
}

#[derive(Clone, Serialize)]
pub struct ModelView {
    id: String,
    size: u64,
    installed: bool,
}

#[derive(Clone, Serialize)]
pub struct Progress {
    model: String,
    received: u64,
    total: u64,
    /// `done`, `failed` or `cancelled` once over.
    state: &'static str,
    error: Option<String>,
}

#[derive(Clone, Serialize)]
pub struct VoiceStatus {
    settings: VoiceSettings,
    /// whisper.cpp is built in and the processor can run it.
    local: bool,
    models: Vec<ModelView>,
    downloading: Option<Progress>,
    api_key_set: bool,
}

pub struct Voice {
    dir: PathBuf,
    settings_file: PathBuf,
    settings: Mutex<VoiceSettings>,
    secrets: Secrets,
    client: reqwest::Client,
    download: Mutex<Option<(Progress, Arc<AtomicBool>)>>,
    #[cfg(feature = "voice-local")]
    loaded: Mutex<Option<(String, whisper_rs::WhisperContext)>>,
}

/// True when local recognition can run here: built with whisper.cpp, and on x86 a
/// processor with AVX2, which the build uses.
pub fn local_supported() -> bool {
    #[cfg(not(feature = "voice-local"))]
    return false;
    #[cfg(all(feature = "voice-local", target_arch = "x86_64"))]
    return std::arch::is_x86_feature_detected!("avx2")
        && std::arch::is_x86_feature_detected!("fma");
    #[cfg(all(feature = "voice-local", not(target_arch = "x86_64")))]
    return true;
}

fn spec(id: &str) -> Result<&'static ModelSpec, String> {
    MODELS
        .iter()
        .find(|m| m.id == id)
        .ok_or_else(|| format!("There is no model called {id}."))
}

impl Voice {
    pub fn new(data: &DataDir) -> Self {
        let settings_file = data.path.join("voice.json");
        let settings = std::fs::read_to_string(&settings_file)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();
        #[cfg(feature = "voice-local")]
        whisper_rs::install_logging_hooks();
        Self {
            dir: data.path.join("models").join("whisper"),
            settings_file,
            settings: Mutex::new(settings),
            secrets: Secrets::new(&DataDir {
                path: data.path.clone(),
                portable: data.portable,
            }),
            client: reqwest::Client::builder()
                .connect_timeout(Duration::from_secs(15))
                .build()
                .unwrap_or_default(),
            download: Mutex::new(None),
            #[cfg(feature = "voice-local")]
            loaded: Mutex::new(None),
        }
    }

    fn settings(&self) -> VoiceSettings {
        self.settings.lock().map(|s| s.clone()).unwrap_or_default()
    }

    fn path(&self, m: &ModelSpec) -> PathBuf {
        self.dir.join(m.file)
    }

    fn status(&self) -> VoiceStatus {
        VoiceStatus {
            settings: self.settings(),
            local: local_supported(),
            models: MODELS
                .iter()
                .map(|m| ModelView {
                    id: m.id.into(),
                    size: m.size,
                    installed: self.path(m).is_file(),
                })
                .collect(),
            downloading: self
                .download
                .lock()
                .ok()
                .and_then(|d| d.as_ref().map(|(p, _)| p.clone())),
            api_key_set: self.secrets.get(KEY_NAME).is_some(),
        }
    }
}

#[tauri::command]
pub fn voice_status(voice: tauri::State<'_, Voice>) -> VoiceStatus {
    voice.status()
}

/// Saves the settings. A new API address drops the stored key unless a key comes with
/// it, so a key is only ever sent where the user typed it in. `api_key`: `None` keeps
/// it, an empty string removes it.
#[tauri::command]
pub fn voice_set_settings(
    voice: tauri::State<'_, Voice>,
    settings: VoiceSettings,
    api_key: Option<String>,
) -> Result<VoiceStatus, String> {
    let base = settings.api_base_url.trim();
    if !base.is_empty() && !base.starts_with("https://") && !is_local(base) {
        return Err(
            "The address must start with https:// (http:// only for this computer).".into(),
        );
    }
    spec(&settings.model)?;
    let old = voice.settings();
    if old.api_base_url != settings.api_base_url && api_key.is_none() {
        voice.secrets.set(KEY_NAME, None)?;
    }
    if let Some(key) = api_key {
        let key = key.trim();
        voice
            .secrets
            .set(KEY_NAME, (!key.is_empty()).then_some(key))?;
    }
    let json = serde_json::to_string_pretty(&settings).map_err(|e| e.to_string())?;
    std::fs::write(&voice.settings_file, json).map_err(|e| e.to_string())?;
    if let Ok(mut s) = voice.settings.lock() {
        *s = settings;
    }
    Ok(voice.status())
}

fn is_local(url: &str) -> bool {
    ["http://127.0.0.1", "http://localhost", "http://[::1]"]
        .iter()
        .any(|p| url.starts_with(p))
}

/// Downloads a model, reporting `voice:download` events, and keeps it only when its hash
/// is right.
#[tauri::command]
pub async fn voice_download(app: AppHandle, model: String) -> Result<(), String> {
    let m = spec(&model)?;
    let voice = app.state::<Voice>();
    let cancel = Arc::new(AtomicBool::new(false));
    {
        let mut d = voice.download.lock().map_err(|e| e.to_string())?;
        if d.is_some() {
            return Err("A model is already downloading.".into());
        }
        *d = Some((progress(m, 0, "downloading", None), cancel.clone()));
    }
    let result = fetch(&app, &voice, m, &cancel).await;
    let end = match &result {
        Ok(()) => progress(m, m.size, "done", None),
        Err(_) if cancel.load(Ordering::Relaxed) => progress(m, 0, "cancelled", None),
        Err(e) => progress(m, 0, "failed", Some(e.clone())),
    };
    if let Ok(mut d) = voice.download.lock() {
        *d = None;
    }
    let _ = app.emit("voice:download", end);
    result
}

fn progress(m: &ModelSpec, received: u64, state: &'static str, error: Option<String>) -> Progress {
    Progress {
        model: m.id.into(),
        received,
        total: m.size,
        state,
        error,
    }
}

async fn fetch(
    app: &AppHandle,
    voice: &Voice,
    m: &ModelSpec,
    cancel: &AtomicBool,
) -> Result<(), String> {
    tokio::fs::create_dir_all(&voice.dir)
        .await
        .map_err(|e| format!("Henia cannot create the models folder: {e}"))?;
    let part = voice.dir.join(format!("{}.part", m.file));
    let response = voice
        .client
        .get(format!("{MODEL_URL}{}", m.file))
        .send()
        .await
        .and_then(|r| r.error_for_status())
        .map_err(|e| format!("The download did not start: {e}"))?;
    let mut out = tokio::fs::File::create(&part)
        .await
        .map_err(|e| format!("Henia cannot write the model: {e}"))?;
    let mut hash = Sha256::new();
    let mut received = 0u64;
    let mut reported = 0u64;
    let mut stream = response.bytes_stream();
    while let Some(chunk) = stream.next().await {
        if cancel.load(Ordering::Relaxed) {
            drop(out);
            let _ = tokio::fs::remove_file(&part).await;
            return Err("Cancelled.".into());
        }
        let chunk = chunk.map_err(|e| format!("The download was cut: {e}"))?;
        received += chunk.len() as u64;
        if received > m.size {
            break;
        }
        hash.update(&chunk);
        out.write_all(&chunk)
            .await
            .map_err(|e| format!("Henia cannot write the model: {e}"))?;
        if received - reported >= 512 * 1024 {
            reported = received;
            let p = progress(m, received, "downloading", None);
            if let Ok(mut d) = voice.download.lock() {
                if let Some((current, _)) = d.as_mut() {
                    *current = p.clone();
                }
            }
            let _ = app.emit("voice:download", p);
        }
    }
    out.flush().await.map_err(|e| e.to_string())?;
    drop(out);
    let actual = format!("{:x}", hash.finalize());
    if received != m.size || actual != m.sha256 {
        let _ = tokio::fs::remove_file(&part).await;
        return Err("The downloaded model is not the published file (its checksum differs). Nothing was kept.".into());
    }
    tokio::fs::rename(&part, voice.path(m))
        .await
        .map_err(|e| format!("Henia cannot finish the download: {e}"))
}

#[tauri::command]
pub fn voice_cancel_download(voice: tauri::State<'_, Voice>) {
    if let Ok(d) = voice.download.lock() {
        if let Some((_, cancel)) = d.as_ref() {
            cancel.store(true, Ordering::Relaxed);
        }
    }
}

#[tauri::command]
pub fn voice_delete_model(
    voice: tauri::State<'_, Voice>,
    model: String,
) -> Result<VoiceStatus, String> {
    let m = spec(&model)?;
    #[cfg(feature = "voice-local")]
    if let Ok(mut l) = voice.loaded.lock() {
        if l.as_ref().is_some_and(|(id, _)| id == m.id) {
            *l = None;
        }
    }
    match std::fs::remove_file(voice.path(m)) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e.to_string()),
    }
    Ok(voice.status())
}

/// The samples of a dictation: little-endian f32, 16 kHz, mono.
pub fn samples(bytes: &[u8]) -> Result<Vec<f32>, String> {
    if !bytes.len().is_multiple_of(4) || bytes.is_empty() {
        return Err("The recording is empty or broken.".into());
    }
    if bytes.len() / 4 > MAX_SAMPLES {
        return Err("A dictation can be ten minutes long at most.".into());
    }
    Ok(bytes
        .as_chunks::<4>()
        .0
        .iter()
        .map(|c| f32::from_le_bytes(*c))
        .collect())
}

/// The recording as a WAV file (16-bit PCM), for the API.
pub fn wav(pcm: &[f32]) -> Vec<u8> {
    let data_len = (pcm.len() * 2) as u32;
    let mut out = Vec::with_capacity(44 + data_len as usize);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data_len).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&(SAMPLE_RATE as u32).to_le_bytes());
    out.extend_from_slice(&(SAMPLE_RATE as u32 * 2).to_le_bytes());
    out.extend_from_slice(&2u16.to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_len.to_le_bytes());
    for s in pcm {
        out.extend_from_slice(&((s.clamp(-1.0, 1.0) * 32767.0) as i16).to_le_bytes());
    }
    out
}

/// A dictation into text. The body is the samples; the `x-language` header is the
/// language (`auto` or a code).
#[tauri::command]
pub async fn voice_transcribe(
    app: AppHandle,
    request: tauri::ipc::Request<'_>,
) -> Result<String, String> {
    let tauri::ipc::InvokeBody::Raw(bytes) = request.body() else {
        return Err("The recording did not arrive.".into());
    };
    let pcm = samples(bytes)?;
    let language = request
        .headers()
        .get("x-language")
        .and_then(|v| v.to_str().ok())
        .filter(|l| l.len() <= 8 && l.chars().all(|c| c.is_ascii_alphabetic() || c == '-'))
        .unwrap_or("auto")
        .to_string();
    let voice = app.state::<Voice>();
    let settings = voice.settings();
    let text = match settings.engine {
        Engine::Api => transcribe_api(&voice, &settings, &pcm, &language).await?,
        Engine::Local => {
            let app = app.clone();
            tauri::async_runtime::spawn_blocking(move || {
                transcribe_local(&app.state::<Voice>(), &settings.model, &pcm, &language)
            })
            .await
            .map_err(|e| e.to_string())??
        }
    };
    Ok(text.trim().to_string())
}

#[cfg(feature = "voice-local")]
fn transcribe_local(
    voice: &Voice,
    model: &str,
    pcm: &[f32],
    language: &str,
) -> Result<String, String> {
    use whisper_rs::{FullParams, SamplingStrategy, WhisperContext, WhisperContextParameters};
    if !local_supported() {
        return Err(
            "This processor cannot run local recognition. Choose the Whisper API in Settings."
                .into(),
        );
    }
    let m = spec(model)?;
    let path = voice.path(m);
    if !path.is_file() {
        return Err("The speech model is not downloaded yet.".into());
    }
    let mut loaded = voice.loaded.lock().map_err(|e| e.to_string())?;
    if loaded.as_ref().is_none_or(|(id, _)| id != m.id) {
        let ctx = WhisperContext::new_with_params(&path, WhisperContextParameters::default())
            .map_err(|e| format!("The speech model did not load: {e}"))?;
        *loaded = Some((m.id.to_string(), ctx));
    }
    let (_, ctx) = loaded.as_ref().ok_or("The speech model did not load.")?;
    let mut state = ctx.create_state().map_err(|e| e.to_string())?;
    let mut params = FullParams::new(SamplingStrategy::Greedy { best_of: 1 });
    params.set_language(Some(language));
    params.set_n_threads(std::thread::available_parallelism().map_or(4, |n| n.get().min(8)) as i32);
    params.set_print_progress(false);
    params.set_print_realtime(false);
    params.set_print_special(false);
    params.set_print_timestamps(false);
    params.set_no_context(true);
    params.set_suppress_blank(true);
    state
        .full(params, pcm)
        .map_err(|e| format!("Recognition failed: {e}"))?;
    let mut text = String::new();
    for i in 0..state.full_n_segments() {
        if let Some(segment) = state.get_segment(i) {
            text.push_str(&segment.to_str_lossy().map_err(|e| e.to_string())?);
        }
    }
    Ok(text)
}

#[cfg(not(feature = "voice-local"))]
fn transcribe_local(_: &Voice, _: &str, _: &[f32], _: &str) -> Result<String, String> {
    Err("This build has no local recognition. Choose the Whisper API in Settings.".into())
}

async fn transcribe_api(
    voice: &Voice,
    settings: &VoiceSettings,
    pcm: &[f32],
    language: &str,
) -> Result<String, String> {
    let base = settings.api_base_url.trim().trim_end_matches('/');
    if base.is_empty() {
        return Err("Set the address of the Whisper API in Settings.".into());
    }
    let boundary = format!("henia{:x}", crate::tray::rand_token());
    let mut body = Vec::new();
    let mut field = |name: &str, value: &str| {
        body.extend_from_slice(format!("--{boundary}\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{value}\r\n").as_bytes());
    };
    field("model", &settings.api_model);
    field("response_format", "json");
    if language != "auto" {
        field("language", language);
    }
    body.extend_from_slice(format!("--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"dictation.wav\"\r\nContent-Type: audio/wav\r\n\r\n").as_bytes());
    body.extend_from_slice(&wav(pcm));
    body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
    let mut request = voice
        .client
        .post(format!("{base}/audio/transcriptions"))
        .header(
            "Content-Type",
            format!("multipart/form-data; boundary={boundary}"),
        )
        .timeout(Duration::from_secs(120))
        .body(body);
    if let Some(key) = voice.secrets.get(KEY_NAME) {
        request = request.bearer_auth(key);
    }
    let response = request
        .send()
        .await
        .map_err(|e| format!("The Whisper API cannot be reached: {e}"))?;
    let status = response.status();
    let text = response.text().await.map_err(|e| e.to_string())?;
    if !status.is_success() {
        return Err(format!(
            "The Whisper API answered {status}: {}",
            text.chars().take(300).collect::<String>()
        ));
    }
    #[derive(Deserialize)]
    struct Answer {
        text: String,
    }
    serde_json::from_str::<Answer>(&text)
        .map(|a| a.text)
        .map_err(|_| "The Whisper API sent an answer without text.".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn samples_are_little_endian_floats_and_bounded() {
        let bytes: Vec<u8> = [0.5f32, -1.0]
            .iter()
            .flat_map(|f| f.to_le_bytes())
            .collect();
        assert_eq!(samples(&bytes).unwrap(), vec![0.5, -1.0]);
        assert!(samples(&[1, 2, 3]).is_err());
        assert!(samples(&[]).is_err());
    }

    #[test]
    fn the_wav_header_says_16_khz_mono_16_bit() {
        let w = wav(&[0.0, 1.0, -1.0]);
        assert_eq!(&w[..4], b"RIFF");
        assert_eq!(&w[8..16], b"WAVEfmt ");
        assert_eq!(u32::from_le_bytes([w[24], w[25], w[26], w[27]]), 16_000);
        assert_eq!(w.len(), 44 + 6);
        assert_eq!(i16::from_le_bytes([w[46], w[47]]), 32767);
    }

    #[test]
    fn every_model_has_a_hash_and_a_size_under_200_mb() {
        for m in MODELS {
            assert_eq!(m.sha256.len(), 64, "{}", m.id);
            assert!(m.size > 30_000_000 && m.size < 200_000_000, "{}", m.id);
        }
    }

    #[test]
    fn a_new_api_address_must_be_https_or_this_computer() {
        assert!(is_local("http://127.0.0.1:8080/v1"));
        assert!(!is_local("http://example.com"));
    }
}
