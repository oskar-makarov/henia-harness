//! Where Henia keeps its data, and where API keys live.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};

const KEYRING_SERVICE: &str = "henia";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DataDir {
    pub path: PathBuf,
    /// Everything, API keys included, stays inside `path`.
    pub portable: bool,
}

/// Where the data folder came from, in the order they are looked at.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Source {
    /// `HENIA_DATA_DIR`: portable.
    Env,
    /// A `data` folder next to the executable: portable.
    Exe,
    /// The folder chosen in Settings, see `relocate`. Not portable: keys stay in the keyring.
    Chosen,
    /// The data folder of the operating system.
    System,
}

impl DataDir {
    /// `HENIA_DATA_DIR`, else a `data` folder next to the executable (both portable),
    /// else the folder chosen in Settings, else the data folder of the operating system.
    pub fn locate() -> Result<Self, String> {
        Self::locate_with_source().map(|(dir, _)| dir)
    }

    pub fn locate_with_source() -> Result<(Self, Source), String> {
        let exe_dir = std::env::current_exe()
            .ok()
            .and_then(|exe| exe.parent().map(Path::to_path_buf));
        let chosen = crate::relocate::location_file()
            .map(|file| crate::relocate::read_location(&file))
            .and_then(|location| location.path);
        Self::resolve(
            std::env::var_os("HENIA_DATA_DIR"),
            exe_dir.as_deref(),
            chosen,
            dirs::data_dir(),
        )
        .ok_or_else(|| "Cannot find a folder for Henia data. Set HENIA_DATA_DIR.".to_string())
    }

    /// The data folder of the operating system, whatever was chosen.
    pub fn system() -> Option<Self> {
        dirs::data_dir().map(|dir| Self {
            path: dir.join("Henia"),
            portable: false,
        })
    }

    fn resolve(
        env: Option<OsString>,
        exe_dir: Option<&Path>,
        chosen: Option<PathBuf>,
        os_data: Option<PathBuf>,
    ) -> Option<(Self, Source)> {
        if let Some(dir) = env.filter(|v| !v.is_empty()) {
            let dir = Self {
                path: PathBuf::from(dir),
                portable: true,
            };
            return Some((dir, Source::Env));
        }
        if let Some(dir) = exe_dir.map(|d| d.join("data")).filter(|d| d.is_dir()) {
            let dir = Self {
                path: dir,
                portable: true,
            };
            return Some((dir, Source::Exe));
        }
        if let Some(dir) = chosen.filter(|d| !d.as_os_str().is_empty()) {
            let dir = Self {
                path: dir,
                portable: false,
            };
            return Some((dir, Source::Chosen));
        }
        os_data.map(|dir| {
            let dir = Self {
                path: dir.join("Henia"),
                portable: false,
            };
            (dir, Source::System)
        })
    }
}

/// API keys: a file in the data folder in portable mode, the system keyring otherwise.
pub struct Secrets {
    file: Option<PathBuf>,
}

impl Secrets {
    pub fn new(data: &DataDir) -> Self {
        Self {
            file: data.portable.then(|| data.path.join("secrets.json")),
        }
    }

    pub fn get(&self, provider_id: &str) -> Option<String> {
        match &self.file {
            Some(file) => read_file(file).remove(provider_id),
            None => keyring::Entry::new(KEYRING_SERVICE, provider_id)
                .and_then(|entry| entry.get_password())
                .ok(),
        }
    }

    /// `None` removes the key.
    pub fn set(&self, provider_id: &str, key: Option<&str>) -> Result<(), String> {
        match &self.file {
            Some(file) => {
                // One save at a time: two read-modify-write runs would lose a key.
                let _one_at_a_time = FILE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
                let mut keys = load_file(file)?;
                match key {
                    Some(key) => keys.insert(provider_id.to_string(), key.to_string()),
                    None => keys.remove(provider_id),
                };
                let text = serde_json::to_string_pretty(&keys).map_err(|e| e.to_string())?;
                // Written beside the file and renamed over it, so a crash leaves the old
                // keys, not half of the new ones.
                let temp = file.with_extension("json.tmp");
                write_private(&temp, &text).map_err(|e| format!("Cannot save the API key: {e}"))?;
                fs::rename(&temp, file).map_err(|e| {
                    let _ = fs::remove_file(&temp);
                    format!("Cannot save the API key: {e}")
                })?;
                Ok(())
            }
            None => {
                let entry = keyring::Entry::new(KEYRING_SERVICE, provider_id)
                    .map_err(|e| format!("Cannot open the system keyring: {e}"))?;
                let result = match key {
                    Some(key) => entry.set_password(key),
                    None => match entry.delete_credential() {
                        Err(keyring::Error::NoEntry) => Ok(()),
                        other => other,
                    },
                };
                result.map_err(|e| format!("Cannot save the API key in the system keyring: {e}"))
            }
        }
    }
}

/// Serializes the read-modify-write of the key file.
static FILE_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn read_file(file: &Path) -> BTreeMap<String, String> {
    fs::read_to_string(file)
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

/// The keys for a save: none when there is no file yet, an error when the file is there but
/// cannot be read, so a save never replaces keys it failed to read with a single one.
fn load_file(file: &Path) -> Result<BTreeMap<String, String>, String> {
    match fs::read_to_string(file) {
        Ok(text) if text.trim().is_empty() => Ok(BTreeMap::new()),
        Ok(text) => serde_json::from_str(&text).map_err(|e| {
            format!(
                "The key file {} is damaged and was left as it is: {e}",
                file.display()
            )
        }),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(BTreeMap::new()),
        Err(e) => Err(format!("Cannot read the key file {}: {e}", file.display())),
    }
}

/// Writes a new file readable by its owner only, from the first byte: no moment when the
/// keys are in a file others can read. A leftover file of the same name is removed first, so
/// the new file is always created here and never written through someone else's.
fn write_private(path: &Path, text: &str) -> std::io::Result<()> {
    use std::io::Write;
    match fs::remove_file(path) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e),
        _ => {}
    }
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options.open(path)?.write_all(text.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn data_dir_order() {
        let exe = tempfile::tempdir().unwrap();
        let os = Some(PathBuf::from("os-data"));
        let chosen = Some(PathBuf::from("D:/Henia"));
        let resolve = |env: Option<&str>, chosen: Option<PathBuf>| {
            let (dir, source) =
                DataDir::resolve(env.map(Into::into), Some(exe.path()), chosen, os.clone())
                    .unwrap();
            (dir.path, dir.portable, source)
        };

        assert_eq!(
            resolve(None, None),
            (
                PathBuf::from("os-data").join("Henia"),
                false,
                Source::System
            )
        );
        // A chosen folder is not portable: API keys stay in the system keyring.
        assert_eq!(
            resolve(None, chosen.clone()),
            (PathBuf::from("D:/Henia"), false, Source::Chosen)
        );
        assert!(Secrets::new(&DataDir {
            path: PathBuf::from("D:/Henia"),
            portable: false
        })
        .file
        .is_none());

        fs::create_dir(exe.path().join("data")).unwrap();
        assert_eq!(
            resolve(None, chosen.clone()),
            (exe.path().join("data"), true, Source::Exe)
        );
        assert_eq!(
            resolve(Some("custom"), chosen),
            (PathBuf::from("custom"), true, Source::Env)
        );
    }

    #[test]
    fn portable_keys_live_in_the_data_folder() {
        let dir = tempfile::tempdir().unwrap();
        let secrets = Secrets::new(&DataDir {
            path: dir.path().to_path_buf(),
            portable: true,
        });
        assert_eq!(secrets.get("venice"), None);
        secrets.set("venice", Some("k1")).unwrap();
        assert_eq!(secrets.get("venice").as_deref(), Some("k1"));
        assert!(dir.path().join("secrets.json").exists());
        secrets.set("venice", None).unwrap();
        assert_eq!(secrets.get("venice"), None);
    }

    fn portable(dir: &Path) -> Secrets {
        Secrets::new(&DataDir {
            path: dir.to_path_buf(),
            portable: true,
        })
    }

    #[test]
    fn a_damaged_key_file_is_not_overwritten_by_the_next_save() {
        let dir = tempfile::tempdir().unwrap();
        let secrets = portable(dir.path());
        secrets.set("a", Some("key-a")).unwrap();
        secrets.set("b", Some("key-b")).unwrap();
        let file = dir.path().join("secrets.json");
        // A half-written file, as a crash in the middle of a save leaves it.
        let whole = fs::read_to_string(&file).unwrap();
        fs::write(&file, &whole[..whole.len() / 2]).unwrap();
        assert!(secrets.set("c", Some("key-c")).is_err());
        assert_eq!(
            fs::read_to_string(&file).unwrap(),
            &whole[..whole.len() / 2]
        );
    }

    #[test]
    fn saves_from_several_threads_keep_every_key() {
        let dir = tempfile::tempdir().unwrap();
        std::thread::scope(|scope| {
            for i in 0..16 {
                let path = dir.path();
                scope.spawn(move || {
                    portable(path)
                        .set(&format!("p{i}"), Some(&format!("key-{i}")))
                        .unwrap();
                });
            }
        });
        let secrets = portable(dir.path());
        for i in 0..16 {
            assert_eq!(
                secrets.get(&format!("p{i}")),
                Some(format!("key-{i}")),
                "p{i}"
            );
        }
    }
}
