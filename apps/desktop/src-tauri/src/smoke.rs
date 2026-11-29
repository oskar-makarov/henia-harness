//! Hooks for the smoke test of the built app (apps/desktop/scripts/smoke.mjs). Only with
//! `HENIA_SMOKE_REPORT` set, the app notes into that file where its core listens, that the
//! window is shown and that the UI asked for the core. Without the variable nothing happens.

use std::path::Path;

use serde_json::{json, Value};

/// Merges `what: true` and the endpoint into the report file.
pub fn note(what: &str, endpoint: &str) {
    if let Some(path) = std::env::var_os("HENIA_SMOKE_REPORT") {
        write(Path::new(&path), what, endpoint);
    }
}

fn write(path: &Path, what: &str, endpoint: &str) {
    let mut report: Value = std::fs::read(path)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_else(|| json!({}));
    report[what] = json!(true);
    report["endpoint"] = json!(endpoint);
    let _ = std::fs::write(path, report.to_string());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notes_add_up_in_one_report() {
        let dir = std::env::temp_dir().join(format!("henia-smoke-{:x}", crate::tray::rand_token()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("report.json");
        write(&file, "window", "ws://127.0.0.1:1/ws?token=t");
        write(&file, "ui", "ws://127.0.0.1:1/ws?token=t");
        let report: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
        assert_eq!(
            report,
            json!({ "window": true, "ui": true, "endpoint": "ws://127.0.0.1:1/ws?token=t" })
        );
    }
}
