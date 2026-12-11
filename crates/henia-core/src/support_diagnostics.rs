//! Подготовленные по запросу пользователя metadata-only пакеты поддержки.
use std::collections::{HashMap, VecDeque};
use std::fs;
use std::io::Read;
use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock};

use henia_protocol::{
    SupportDiagnosticsKind as Kind, SupportDiagnosticsPreview as Preview,
    SupportDiagnosticsSource as Source, SupportDiagnosticsStatus as Status,
};
use serde::Serialize;
use serde_json::Value;
use sha2::{Digest, Sha256};

pub(crate) const MAX_BYTES: usize = 2 * 1024 * 1024;
const MAX_RECORDS: usize = 4096;
const TTL: u64 = 10 * 60 * 1000;
const MAX_SAFE: u64 = 9_007_199_254_740_991;

pub(crate) fn schema() -> &'static Value {
    static SCHEMA: OnceLock<Value> = OnceLock::new();
    SCHEMA.get_or_init(|| {
        serde_json::from_str(include_str!("../../../diagnostics/schema.json"))
            .expect("diagnostics schema")
    })
}

fn member(list: &Value, value: &Value) -> bool {
    list.as_array().is_some_and(|values| values.contains(value))
}
fn hex(value: &Value, len: usize) -> bool {
    value
        .as_str()
        .is_some_and(|s| s.len() == len && s.bytes().all(|c| c.is_ascii_hexdigit()))
}
fn uuid(value: &Value) -> bool {
    value.as_str().is_some_and(|s| {
        s.len() == 36
            && s.bytes().enumerate().all(|(i, c)| {
                if matches!(i, 8 | 13 | 18 | 23) {
                    c == b'-'
                } else {
                    c.is_ascii_hexdigit()
                }
            })
    })
}
fn number(value: &Value, range: &Value) -> bool {
    value.as_u64().is_some_and(|n| {
        n <= MAX_SAFE
            && range[0].as_u64().is_some_and(|min| n >= min)
            && range[1].as_u64().is_some_and(|max| n <= max)
    })
}
pub(crate) fn version(value: &Value) -> bool {
    let Some(s) = value.as_str() else {
        return false;
    };
    if s.is_empty()
        || s.len() > 64
        || !s
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'-' | b'+'))
    {
        return false;
    }
    let (main, build) = s
        .split_once('+')
        .map_or((s, None), |(main, build)| (main, Some(build)));
    let (core, prerelease) = main
        .split_once('-')
        .map_or((main, None), |(core, pre)| (core, Some(pre)));
    let identifiers = |value: &str, prerelease: bool| {
        value.split('.').all(|part| {
            !part.is_empty()
                && part.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-')
                && !(prerelease
                    && part.len() > 1
                    && part.starts_with('0')
                    && part.bytes().all(|c| c.is_ascii_digit()))
        })
    };
    if build.is_some_and(|v| !identifiers(v, false))
        || prerelease.is_some_and(|v| !identifiers(v, true))
    {
        return false;
    }
    let parts: Vec<_> = core.split('.').collect();
    parts.len() == 3
        && parts.iter().all(|p| {
            !p.is_empty()
                && p.len() <= 6
                && p.bytes().all(|c| c.is_ascii_digit())
                && (p.len() == 1 || !p.starts_with('0'))
        })
        && !s.ends_with(['.', '-', '+'])
        && s.matches('+').count() <= 1
}

/// Повторная проверка данных с диска; неизвестные поля не пересылаются.
pub(crate) fn valid_record(value: &Value) -> bool {
    let Some(record) = value.as_object() else {
        return false;
    };
    let rules = schema();
    if rules["record_required"]
        .as_array()
        .unwrap()
        .iter()
        .any(|key| {
            !record.contains_key(key.as_str().unwrap())
                && !member(
                    &rules["record_optional_by_area"][value["area"].as_str().unwrap_or_default()],
                    key,
                )
        })
    {
        return false;
    }
    if !member(
        &rules["actions"][value["area"].as_str().unwrap_or_default()],
        &value["action"],
    ) || !member(&rules["phases"], &value["phase"])
    {
        return false;
    }
    for (key, field) in record {
        if !member(&rules["record_fields"], &Value::String(key.clone())) {
            return false;
        }
        let valid = match key.as_str() {
            "area" | "action" | "phase" => true,
            "core_version" => version(field),
            "name" => member(&rules["names"], field),
            "code" => member(&rules["codes"], field),
            "session_id" => hex(field, 32),
            "connection_id" | "context_id" => hex(field, 32) || uuid(field),
            "ui" => valid_ui(field),
            _ => number(field, &rules["record_numbers"][key]),
        };
        if !valid {
            return false;
        }
    }
    if value["area"] == "ui" && !record.contains_key("ui") {
        return false;
    }
    serde_json::to_vec(value).is_ok_and(|bytes| bytes.len() < 1024)
}

fn valid_ui(value: &Value) -> bool {
    let Some(fields) = value.as_object() else {
        return false;
    };
    let rules = &schema()["ui"];
    if rules["required"]
        .as_array()
        .unwrap()
        .iter()
        .any(|key| !fields.contains_key(key.as_str().unwrap()))
    {
        return false;
    }
    fields.iter().all(|(key, field)| {
        if !rules["enums"][key].is_null() {
            return member(&rules["enums"][key], field);
        }
        if !rules["numbers"][key].is_null() {
            return number(field, &rules["numbers"][key]);
        }
        match rules["ids"][key].as_str() {
            Some("hex32") => hex(field, 32),
            Some("uuid") => uuid(field),
            _ => false,
        }
    })
}

#[derive(Serialize)]
struct Bundle {
    schema: u8,
    created_at: u64,
    app_version: &'static str,
    sources: Vec<BundleSource>,
}
#[derive(Serialize)]
pub(crate) struct BundleSource {
    kind: Kind,
    status: Status,
    #[serde(skip_serializing_if = "Option::is_none")]
    version: Option<String>,
    records: VecDeque<Value>,
}

fn unavailable(kind: Kind, status: Status) -> BundleSource {
    BundleSource {
        kind,
        status,
        version: None,
        records: VecDeque::new(),
    }
}

fn office_source(value: Value) -> BundleSource {
    let invalid = || unavailable(Kind::Office, Status::Unavailable);
    let Some(object) = value.as_object() else {
        return invalid();
    };
    if object
        .keys()
        .any(|key| !matches!(key.as_str(), "kind" | "status" | "version" | "records"))
        || value["kind"] != "office"
    {
        return invalid();
    }
    let status = match value["status"].as_str() {
        Some("ready") => Status::Ready,
        Some("truncated") => Status::Truncated,
        Some("unavailable") => Status::Unavailable,
        Some("unsupported") => Status::Unsupported,
        _ => return invalid(),
    };
    if object.get("version").is_some_and(|v| !version(v)) {
        return invalid();
    }
    let Some(records) = value["records"].as_array() else {
        return invalid();
    };
    if records.len() > MAX_RECORDS
        || records.iter().any(|r| !valid_record(r))
        || (matches!(status, Status::Unavailable | Status::Unsupported) && !records.is_empty())
    {
        return invalid();
    }
    BundleSource {
        kind: Kind::Office,
        status,
        version: value["version"].as_str().map(str::to_owned),
        records: records.iter().cloned().collect(),
    }
}

struct Entry {
    preview: Preview,
    bytes: Arc<Vec<u8>>,
}
#[derive(Default)]
pub(crate) struct Cache {
    entries: HashMap<String, Entry>,
    preparing: usize,
}
struct Reservation(Arc<Mutex<Cache>>);
impl Drop for Reservation {
    fn drop(&mut self) {
        crate::lock(&self.0).preparing -= 1;
    }
}
impl Cache {
    fn reserve(cache: &Arc<Mutex<Self>>, now: u64) -> Result<Reservation, String> {
        let mut state = crate::lock(cache);
        state
            .entries
            .retain(|_, entry| entry.preview.expires_at > now);
        if state.entries.len() + state.preparing >= 2 {
            return Err("Two diagnostic packages are already prepared or being collected.".into());
        }
        state.preparing += 1;
        Ok(Reservation(cache.clone()))
    }
    pub(crate) fn bytes(&mut self, id: &str, now: u64) -> Option<Arc<Vec<u8>>> {
        self.entries
            .retain(|_, entry| entry.preview.expires_at > now);
        self.entries.get(id).map(|entry| entry.bytes.clone())
    }
    pub(crate) fn remove(&mut self, id: &str) {
        self.entries.remove(id);
    }
}

fn regular(path: &Path, directory: bool) -> bool {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return false;
    };
    if meta.file_type().is_symlink()
        || (directory && !meta.is_dir())
        || (!directory && !meta.is_file())
    {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if !directory && meta.nlink() != 1 {
            return false;
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x400 != 0 {
            return false;
        }
    }
    directory || meta.len() <= 5 * 1024 * 1024
}

fn open_regular(path: &Path) -> Option<fs::File> {
    if !regular(path, false) {
        return None;
    }
    let before = fs::symlink_metadata(path).ok()?;
    let mut options = fs::OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.share_mode(1);
    }
    let file = options.open(path).ok()?;
    let opened = file.metadata().ok()?;
    if !opened.is_file()
        || before.len() != opened.len()
        || before.modified().ok() != opened.modified().ok()
        || !regular(path, false)
    {
        return None;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let after = fs::symlink_metadata(path).ok()?;
        if opened.nlink() != 1
            || before.ino() != opened.ino()
            || before.dev() != opened.dev()
            || after.ino() != opened.ino()
            || after.dev() != opened.dev()
        {
            return None;
        }
    }
    Some(file)
}
fn local_source(data: &Path) -> BundleSource {
    let dir = data.join("diagnostics");
    let mut source = BundleSource {
        kind: Kind::Desktop,
        status: Status::Ready,
        version: Some(env!("CARGO_PKG_VERSION").into()),
        records: VecDeque::new(),
    };
    if !dir
        .ancestors()
        .all(|p| p.as_os_str().is_empty() || regular(p, true))
    {
        source.status = Status::Unavailable;
        return source;
    }
    for name in [
        "harness.3.jsonl",
        "harness.2.jsonl",
        "harness.1.jsonl",
        "harness.jsonl",
        "proxy.3.jsonl",
        "proxy.2.jsonl",
        "proxy.1.jsonl",
        "proxy.jsonl",
    ] {
        let path = dir.join(name);
        if !path.exists() {
            continue;
        }
        if !regular(&path, false) {
            source.status = Status::Truncated;
            continue;
        }
        let Some(file) = open_regular(&path) else {
            source.status = Status::Truncated;
            continue;
        };
        let mut bytes = Vec::new();
        let limit = if name.starts_with("proxy") {
            1024 * 1024
        } else {
            5 * 1024 * 1024
        };
        if file.take(limit + 1).read_to_end(&mut bytes).is_err() || bytes.len() as u64 > limit {
            source.status = Status::Truncated;
            continue;
        }
        let mut accepted = 0;
        for line in bytes
            .split(|b| *b == b'\n')
            .rev()
            .filter(|line| !line.is_empty())
        {
            if line.len() >= 1024 {
                source.status = Status::Truncated;
                continue;
            }
            match serde_json::from_slice::<Value>(line) {
                Ok(record) if valid_record(&record) => {
                    source.records.push_back(record);
                    accepted += 1;
                }
                _ => {
                    source.status = Status::Truncated;
                    continue;
                }
            }
            if accepted >= MAX_RECORDS {
                source.status = Status::Truncated;
                break;
            }
        }
    }
    source.records.make_contiguous().sort_by_key(|r| {
        (
            r["ts_ms"].as_u64().unwrap_or(0),
            r["pid"].as_u64().unwrap_or(0),
            r["ordinal"].as_u64().unwrap_or(0),
        )
    });
    while source.records.len() > MAX_RECORDS {
        source.records.pop_front();
        source.status = Status::Truncated;
    }
    source
}

pub(crate) fn export_office(data: &Path) -> Result<Vec<u8>, String> {
    let mut source = local_source(data);
    source.kind = Kind::Office;
    let mut size: usize = source
        .records
        .iter()
        .map(|r| serde_json::to_vec(r).unwrap().len() + 1)
        .sum();
    while size > MAX_BYTES - 2048 {
        size -= serde_json::to_vec(
            &source
                .records
                .pop_front()
                .ok_or("Invalid diagnostics size.")?,
        )
        .unwrap()
        .len()
            + 1;
        source.status = Status::Truncated;
    }
    serde_json::to_vec(&source).map_err(|_| "Cannot encode diagnostic metadata.".into())
}

pub(crate) async fn prepare(
    shared: &crate::app::Shared,
    space_id: Option<String>,
) -> Result<Preview, String> {
    if let Some(id) = &space_id {
        crate::spaces::profile(&shared.store, id)?;
    }
    let now = crate::now_ms();
    let reservation = Cache::reserve(&shared.support_diagnostics, now)?;
    let office = if let Some(id) = space_id {
        Some(
            match tokio::time::timeout(
                std::time::Duration::from_secs(5),
                crate::space_runtime::diagnostics(shared, &id),
            )
            .await
            {
                Ok(Ok(value)) => office_source(value),
                _ => unavailable(Kind::Office, Status::Unavailable),
            },
        )
    } else {
        None
    };
    let data = shared.data_dir.clone();
    tokio::task::spawn_blocking(move || {
        let mut bundle = Bundle {
            schema: 1,
            created_at: now,
            app_version: env!("CARGO_PKG_VERSION"),
            sources: vec![local_source(&data)],
        };
        if let Some(office) = office {
            bundle.sources.push(office);
        }
        // Запас покрывает весь envelope, версии и смену ready на truncated.
        let mut size: usize = bundle
            .sources
            .iter()
            .flat_map(|s| &s.records)
            .map(|r| serde_json::to_vec(r).unwrap().len() + 1)
            .sum();
        let mut records: usize = bundle.sources.iter().map(|s| s.records.len()).sum();
        while size > MAX_BYTES - 2048 || records > MAX_RECORDS {
            let index = bundle
                .sources
                .iter()
                .enumerate()
                .filter_map(|(i, s)| {
                    s.records
                        .front()
                        .and_then(|r| r["ts_ms"].as_u64())
                        .map(|at| (i, at))
                })
                .min_by_key(|(_, at)| *at)
                .map(|(i, _)| i)
                .ok_or("Invalid diagnostics size.")?;
            let source = &mut bundle.sources[index];
            size -= serde_json::to_vec(&source.records.pop_front().unwrap())
                .unwrap()
                .len()
                + 1;
            source.status = Status::Truncated;
            records -= 1;
        }
        let bytes =
            serde_json::to_vec(&bundle).map_err(|_| "Cannot encode diagnostic metadata.")?;
        if bytes.len() > MAX_BYTES {
            return Err("Diagnostic package is too large.".into());
        }
        let preview = Preview {
            id: crate::new_id(),
            created_at: now,
            expires_at: now + TTL,
            bytes: bytes.len() as u32,
            sha256: format!("{:x}", Sha256::digest(&bytes)),
            sources: bundle
                .sources
                .iter()
                .map(|source| Source {
                    kind: source.kind,
                    status: source.status,
                    records: source.records.len() as u32,
                    version: source.version.clone(),
                })
                .collect(),
        };
        crate::lock(&reservation.0).entries.insert(
            preview.id.clone(),
            Entry {
                preview: preview.clone(),
                bytes: Arc::new(bytes),
            },
        );
        Ok(preview)
    })
    .await
    .map_err(|_| "Cannot prepare diagnostic metadata.")?
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    fn record() -> Value {
        json!({"schema":1,"pid":1,"core_version":"0.1.28","ordinal":1,"ts_ms":1,"area":"core","action":"command","phase":"begin","name":"GetSession"})
    }
    #[test]
    fn record_export_refuses_payloads_and_invalid_metadata() {
        assert!(valid_record(&record()));
        for field in ["message", "token", "path", "payload", "headers", "argv"] {
            let mut value = record();
            value[field] = json!("private");
            assert!(!valid_record(&value));
        }
        let mut value = record();
        value["name"] = json!("PrivateSecret");
        assert!(!valid_record(&value));
        for invalid in ["1.2.3-..", "1.2.3-01", "1.2.3+", "1.2.3+foo+bar"] {
            assert!(!version(&json!(invalid)));
        }
        assert!(version(&json!("1.2.3-alpha.1+build-01")));
        value = record();
        value["ts_ms"] = json!(MAX_SAFE + 1);
        assert!(!valid_record(&value));
        value = record();
        value["pid"] = json!(1.5);
        assert!(!valid_record(&value));
        value = record();
        value["ui"] = json!({"area":"ui","action":"click","phase":"state","text":"private"});
        assert!(!valid_record(&value));
    }

    #[test]
    fn office_export_is_strict_and_legacy_proxy_version_is_not_invented() {
        let mut proxy = record();
        proxy.as_object_mut().unwrap().remove("core_version");
        assert!(!valid_record(&proxy));
        proxy["area"] = json!("proxy");
        proxy["action"] = json!("forward");
        proxy["tcp_bytes"] = json!(65536);
        assert!(valid_record(&proxy));
        // What the bridge says about a closed connection.
        proxy["code"] = json!("core_closed");
        proxy["up_bytes"] = json!(12);
        proxy["down_bytes"] = json!(34);
        assert!(valid_record(&proxy));
        let good = json!({"kind":"office","status":"ready","records":[proxy.clone()]});
        assert!(matches!(office_source(good.clone()).status, Status::Ready));
        for key in ["payload", "token", "path"] {
            let mut bad = good.clone();
            bad["records"][0][key] = json!("secret");
            assert!(matches!(office_source(bad).status, Status::Unavailable));
        }
        let mut bad = good.clone();
        bad["records"][0]["tcp_bytes"] = json!(268435457u64);
        assert!(matches!(office_source(bad).status, Status::Unavailable));
        let mut bad = good;
        bad["status"] = json!("unsupported");
        assert!(matches!(office_source(bad).status, Status::Unavailable));
        assert!(matches!(
            office_source(json!({"kind":"office","status":"unsupported","records":[]})).status,
            Status::Unsupported
        ));
    }

    #[test]
    fn collector_rejects_oversized_lines_and_linked_files() {
        let dir = tempfile::tempdir().unwrap();
        let logs = dir.path().join("diagnostics");
        fs::create_dir(&logs).unwrap();
        fs::write(logs.join("harness.jsonl"), vec![b'x'; 1024 * 1024]).unwrap();
        let source = local_source(dir.path());
        assert!(matches!(source.status, Status::Truncated));
        assert!(source.records.is_empty());
        let other = dir.path().join("other");
        fs::write(&other, format!("{}\n", record())).unwrap();
        fs::remove_file(logs.join("harness.jsonl")).unwrap();
        fs::hard_link(&other, logs.join("harness.jsonl")).unwrap();
        #[cfg(unix)]
        assert!(local_source(dir.path()).records.is_empty());
        #[cfg(windows)]
        { /* Проверка nlink отсутствует в stable Windows std; запись только после validation. */
        }
    }

    #[test]
    fn combined_journals_keep_latest_metadata_by_time_not_filename() {
        let dir = tempfile::tempdir().unwrap();
        let logs = dir.path().join("diagnostics");
        fs::create_dir(&logs).unwrap();
        for (name, start) in [("harness.jsonl", 10_000), ("proxy.jsonl", 1)] {
            let mut lines = String::new();
            for index in 0..MAX_RECORDS {
                let mut row = record();
                row["ts_ms"] = json!(start + index);
                lines.push_str(&serde_json::to_string(&row).unwrap());
                lines.push('\n');
            }
            fs::write(logs.join(name), lines).unwrap();
        }
        let source = local_source(dir.path());
        assert_eq!(source.records.len(), MAX_RECORDS);
        assert_eq!(source.records.front().unwrap()["ts_ms"], 10_000);
        assert_eq!(
            source.records.back().unwrap()["ts_ms"],
            10_000 + MAX_RECORDS - 1
        );
        assert!(matches!(source.status, Status::Truncated));
    }
    #[test]
    fn cache_reserves_concurrent_admission_and_expiry() {
        let cache = Arc::new(Mutex::new(Cache::default()));
        let first = Cache::reserve(&cache, 1).unwrap();
        let second = Cache::reserve(&cache, 1).unwrap();
        assert!(Cache::reserve(&cache, 1).is_err());
        drop(first);
        assert!(Cache::reserve(&cache, 1).is_ok());
        drop(second);
        let preview = Preview {
            id: "a".repeat(32),
            created_at: 1,
            expires_at: 10,
            bytes: 2,
            sha256: "f".repeat(64),
            sources: vec![],
        };
        crate::lock(&cache).entries.insert(
            preview.id.clone(),
            Entry {
                preview,
                bytes: Arc::new(b"{}".to_vec()),
            },
        );
        assert!(crate::lock(&cache).bytes(&"b".repeat(32), 2).is_none());
        assert_eq!(
            &**crate::lock(&cache).bytes(&"a".repeat(32), 2).unwrap(),
            b"{}"
        );
        assert!(crate::lock(&cache).bytes(&"a".repeat(32), 10).is_none());
    }

    #[tokio::test]
    async fn prepared_bytes_are_sanitized_immutable_and_match_preview() {
        let dir = tempfile::tempdir().unwrap();
        let app = crate::App::open(&crate::data::DataDir {
            path: dir.path().to_path_buf(),
            portable: true,
        })
        .unwrap();
        let path = dir.path().join("diagnostics/harness.2.jsonl");
        let mut private = record();
        private["payload"] = serde_json::json!("never-export-private-message");
        std::fs::write(&path, format!("{}\n{}\n", record(), private)).unwrap();
        let shared = app.shared();
        let preview = prepare(&shared, None).await.unwrap();
        let bytes = crate::lock(&shared.support_diagnostics)
            .bytes(&preview.id, preview.created_at)
            .unwrap();
        assert_eq!(preview.bytes as usize, bytes.len());
        assert_eq!(preview.sha256, format!("{:x}", Sha256::digest(&**bytes)));
        assert!(!String::from_utf8_lossy(&bytes).contains("never-export"));
        let envelope: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(envelope["schema"], 1);
        assert_eq!(envelope["sources"][0]["status"], "truncated");
        assert!(!envelope["sources"][0]["records"]
            .as_array()
            .unwrap()
            .is_empty());
        std::fs::write(path, "changed after consent").unwrap();
        assert_eq!(
            &**crate::lock(&shared.support_diagnostics)
                .bytes(&preview.id, preview.created_at)
                .unwrap(),
            &**bytes
        );
        assert!(crate::lock(&shared.support_diagnostics)
            .bytes(&preview.id, preview.expires_at)
            .is_none());
        app.close().await;
    }
}
