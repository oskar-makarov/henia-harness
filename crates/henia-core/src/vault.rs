//! Secrets the agent uses by name and never sees.
//!
//! The user keeps named values here (API tokens, signing keys, CLI passwords). Their values
//! live in the system keyring (in `secrets.json` in portable mode, through [`Secrets`]);
//! the settings table holds only names, descriptions and limits. The agent writes
//! `{{secret:NAME}}` in a tool argument, or asks for environment variables on the shell
//! tool; the value goes in only when the tool runs. Every value, in every form a tool may
//! print it in, is replaced with its placeholder in everything that leaves the tool: the
//! feed, the result the model reads, the history, exports and the phone stream.

use std::borrow::Cow;
use std::path::Path;
use std::sync::{Arc, RwLock};

use base64::engine::general_purpose::{STANDARD, STANDARD_NO_PAD, URL_SAFE, URL_SAFE_NO_PAD};
use base64::Engine;
use henia_protocol::{SecretInfo, SecretInput, SecretKind, SecretScope};
use regex::Regex;
use serde::de::DeserializeOwned;
use serde::Serialize;
use serde_json::Value;

use crate::data::Secrets;
use crate::store::Store;

const SETTING: &str = "vault.secrets";
/// Shorter values would be found everywhere.
pub const MIN_VALUE_CHARS: usize = 6;
/// The tool that lists the secrets of the session.
pub const LIST: &str = "list_secrets";

fn value_key(id: &str) -> String {
    format!("vault:{id}")
}

pub fn placeholder(name: &str) -> String {
    format!("{{{{secret:{name}}}}}")
}

fn reference_pattern() -> &'static Regex {
    static PATTERN: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    PATTERN.get_or_init(|| Regex::new(r"\{\{\s*secret:([A-Za-z_][A-Za-z0-9_]*)\s*\}\}").unwrap())
}

fn valid_name(name: &str) -> bool {
    let mut chars = name.chars();
    chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// The scrubber for the values in the vault now. Rebuilt when the vault changes.
#[derive(Default)]
pub struct Vault {
    scrubber: RwLock<Arc<Scrubber>>,
}

impl Vault {
    pub fn scrubber(&self) -> Arc<Scrubber> {
        self.scrubber
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Reads every value again. Called at start, after a change and before a use (a file
    /// may have changed since).
    pub fn reload(&self, store: &Store, secrets: &Secrets) {
        let pairs: Vec<(String, String)> = records(store)
            .iter()
            .filter_map(|info| Some((info.name.clone(), read_value(secrets, info)?)))
            .collect();
        *self.scrubber.write().unwrap_or_else(|e| e.into_inner()) = Arc::new(Scrubber::new(&pairs));
    }
}

fn records(store: &Store) -> Vec<SecretInfo> {
    store
        .json_setting::<Vec<SecretInfo>>(SETTING)
        .ok()
        .flatten()
        .unwrap_or_default()
}

fn save_records(store: &Store, records: &[SecretInfo]) -> Result<(), String> {
    // `has_value` is worked out when listed, never stored as a fact.
    let stored: Vec<SecretInfo> = records
        .iter()
        .cloned()
        .map(|mut r| {
            r.has_value = false;
            r
        })
        .collect();
    store.set_json_setting(SETTING, &stored)
}

/// The value of a secret: the stored text, or the content of its file now.
pub fn read_value(secrets: &Secrets, info: &SecretInfo) -> Option<String> {
    match info.kind {
        SecretKind::Text => secrets.get(&value_key(&info.id)),
        SecretKind::File => std::fs::read_to_string(info.file_path.as_deref()?).ok(),
    }
    .filter(|v| !v.is_empty())
}

/// Every secret, with whether its value is there.
pub fn list(store: &Store, secrets: &Secrets) -> Vec<SecretInfo> {
    let mut all = records(store);
    for info in &mut all {
        info.has_value = read_value(secrets, info).is_some();
    }
    all.sort_by(|a, b| a.name.cmp(&b.name).then(a.id.cmp(&b.id)));
    all
}

fn same_path(a: &str, b: &str) -> bool {
    let norm = |p: &str| {
        let p = p.trim().trim_end_matches(['/', '\\']).replace('\\', "/");
        if cfg!(windows) {
            p.to_lowercase()
        } else {
            p
        }
    };
    norm(a) == norm(b)
}

fn applies(scope: &SecretScope, project: &Path) -> bool {
    match scope {
        SecretScope::Global => true,
        SecretScope::Project { path } => same_path(path, &project.to_string_lossy()),
    }
}

/// The secrets a session in `project` can use. A project secret wins over a global one of
/// the same name.
pub fn visible(store: &Store, project: &Path) -> Vec<SecretInfo> {
    let mut chosen: Vec<SecretInfo> = Vec::new();
    for info in records(store)
        .into_iter()
        .filter(|i| applies(&i.scope, project))
    {
        match chosen.iter_mut().find(|c| c.name == info.name) {
            Some(existing) if matches!(info.scope, SecretScope::Project { .. }) => *existing = info,
            Some(_) => {}
            None => chosen.push(info),
        }
    }
    chosen.sort_by(|a, b| a.name.cmp(&b.name));
    chosen
}

pub fn save(
    store: &Store,
    secrets: &Secrets,
    vault: &Vault,
    input: SecretInput,
    now: u64,
) -> Result<SecretInfo, String> {
    let name = input.name.trim().to_string();
    if !valid_name(&name) {
        return Err("A secret name has letters, digits and _, and starts with a letter.".into());
    }
    if let SecretScope::Project { path } = &input.scope {
        if path.trim().is_empty() {
            return Err("Choose the project of the secret.".into());
        }
    }
    let mut all = records(store);
    let taken = all.iter().any(|r| {
        r.name == name
            && Some(&r.id) != input.id.as_ref()
            && match (&r.scope, &input.scope) {
                (SecretScope::Global, SecretScope::Global) => true,
                (SecretScope::Project { path: a }, SecretScope::Project { path: b }) => {
                    same_path(a, b)
                }
                _ => false,
            }
    });
    if taken {
        return Err(format!("There is already a secret named {name} here."));
    }
    let existing = input
        .id
        .as_ref()
        .and_then(|id| all.iter().position(|r| &r.id == id));
    if input.id.is_some() && existing.is_none() {
        return Err("This secret no longer exists.".into());
    }
    let value = input.value.filter(|v| !v.is_empty());
    let mut info = match existing {
        Some(i) => all[i].clone(),
        None => SecretInfo {
            id: crate::new_id(),
            name: name.clone(),
            description: String::new(),
            scope: input.scope.clone(),
            kind: input.kind,
            file_path: None,
            allowed_commands: Vec::new(),
            allowed_domains: Vec::new(),
            created_at: now,
            last_used_at: None,
            has_value: false,
        },
    };
    if existing.is_none() && value.is_none() {
        return Err(match input.kind {
            SecretKind::Text => "Enter the value of the secret.".into(),
            SecretKind::File => "Choose the file of the secret.".into(),
        });
    }
    let kind_changed = existing.is_some() && info.kind != input.kind;
    if kind_changed && value.is_none() {
        return Err("Enter the new value of the secret.".into());
    }
    match (input.kind, &value) {
        (SecretKind::Text, Some(value)) => {
            if value.chars().count() < MIN_VALUE_CHARS {
                return Err(format!(
                    "A secret has at least {MIN_VALUE_CHARS} characters."
                ));
            }
            secrets.set(&value_key(&info.id), Some(value))?;
            info.file_path = None;
        }
        (SecretKind::File, Some(path)) => {
            let path = path.trim();
            let content =
                std::fs::read_to_string(path).map_err(|e| format!("Cannot read {path}: {e}"))?;
            if content.trim().chars().count() < MIN_VALUE_CHARS {
                return Err(format!(
                    "The file has fewer than {MIN_VALUE_CHARS} characters."
                ));
            }
            secrets.set(&value_key(&info.id), None)?;
            info.file_path = Some(path.to_string());
        }
        (_, None) => {}
    }
    info.name = name;
    info.description = input.description.trim().to_string();
    info.scope = input.scope;
    info.kind = input.kind;
    info.allowed_commands = tidy(input.allowed_commands);
    info.allowed_domains = tidy(input.allowed_domains)
        .into_iter()
        .map(|d| {
            d.trim_start_matches("https://")
                .trim_start_matches("http://")
                .trim_start_matches("*.")
                .trim_end_matches('/')
                .to_lowercase()
        })
        .collect();
    match existing {
        Some(i) => all[i] = info.clone(),
        None => all.push(info.clone()),
    }
    save_records(store, &all)?;
    vault.reload(store, secrets);
    info.has_value = read_value(secrets, &info).is_some();
    Ok(info)
}

fn tidy(items: Vec<String>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for item in items {
        let item = item.trim().to_string();
        if !item.is_empty() && !out.contains(&item) {
            out.push(item);
        }
    }
    out
}

pub fn delete(store: &Store, secrets: &Secrets, vault: &Vault, id: &str) -> Result<(), String> {
    let mut all = records(store);
    all.retain(|r| r.id != id);
    secrets.set(&value_key(id), None)?;
    save_records(store, &all)?;
    vault.reload(store, secrets);
    Ok(())
}

pub fn touch(store: &Store, ids: &[String], now: u64) {
    let mut all = records(store);
    for info in all.iter_mut().filter(|r| ids.contains(&r.id)) {
        info.last_used_at = Some(now);
    }
    let _ = save_records(store, &all);
}

/// The names in `{{secret:NAME}}` references in `text`, each once.
pub fn references(text: &str) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    for capture in reference_pattern().captures_iter(text) {
        let name = capture[1].to_string();
        if !names.contains(&name) {
            names.push(name);
        }
    }
    names
}

/// Replaces every reference with what `value` gives for its name.
pub fn substitute(text: &str, value: impl Fn(&str) -> Option<String>) -> String {
    reference_pattern()
        .replace_all(text, |c: &regex::Captures| {
            value(&c[1]).unwrap_or_else(|| c[0].to_string())
        })
        .into_owned()
}

/// Replaces references in every string of a JSON value.
pub fn substitute_value(value: &mut Value, with: &dyn Fn(&str) -> Option<String>) {
    match value {
        Value::String(text) => {
            if reference_pattern().is_match(text) {
                *text = substitute(text, with);
            }
        }
        Value::Array(items) => items.iter_mut().for_each(|v| substitute_value(v, with)),
        Value::Object(map) => map.values_mut().for_each(|v| substitute_value(v, with)),
        _ => {}
    }
}

/// The host a web address goes to, as the HTTP client parses it. Only the one address
/// given to `web_fetch` counts: hosts guessed from a command line or other arguments can
/// differ from where the bytes really go, so a secret limited to domains asks there.
pub fn url_host(url: &str) -> Option<String> {
    reqwest::Url::parse(url.trim())
        .ok()
        .filter(|u| matches!(u.scheme(), "http" | "https"))
        .and_then(|u| u.host_str().map(str::to_lowercase))
}

fn host_allowed(host: &str, domain: &str) -> bool {
    host == domain || host.ends_with(&format!(".{domain}"))
}

/// Whether a use stays within the secret's limits: a command that starts with one of its
/// commands, or addresses only on its domains. A secret without limits goes anywhere.
pub fn in_scope(info: &SecretInfo, command: Option<&str>, hosts: &[String]) -> bool {
    if info.allowed_commands.is_empty() && info.allowed_domains.is_empty() {
        return true;
    }
    // Matched like a prefix rule: only one plain command in both shells counts, so
    // `gh release; curl ...` or a substitution is never a `gh release` command. The
    // references themselves stand for one plain word.
    let command_ok = command.is_some_and(|command| {
        let plain = substitute(command, |_| Some("SECRET".into()));
        info.allowed_commands
            .iter()
            .any(|prefix| crate::permissions::rule_matches(prefix, &plain))
    });
    let hosts_ok = !hosts.is_empty()
        && !info.allowed_domains.is_empty()
        && hosts
            .iter()
            .all(|h| info.allowed_domains.iter().any(|d| host_allowed(h, d)));
    command_ok || hosts_ok
}

/// Finds secret values in text and puts their placeholders in their place.
#[derive(Default)]
pub struct Scrubber {
    /// Every form of every value, longest first, with its placeholder.
    forms: Vec<(String, String)>,
    longest: usize,
}

impl Scrubber {
    pub fn new(secrets: &[(String, String)]) -> Self {
        let mut forms: Vec<(String, String)> = Vec::new();
        for (name, value) in secrets {
            let placeholder = placeholder(name);
            for form in forms_of(value) {
                if form.chars().count() >= MIN_VALUE_CHARS && !forms.iter().any(|(f, _)| *f == form)
                {
                    forms.push((form, placeholder.clone()));
                }
            }
        }
        forms.sort_by_key(|f| std::cmp::Reverse(f.0.len()));
        let longest = forms.first().map(|(f, _)| f.len()).unwrap_or(0);
        Self { forms, longest }
    }

    pub fn is_empty(&self) -> bool {
        self.forms.is_empty()
    }

    pub fn scrub<'a>(&self, text: &'a str) -> Cow<'a, str> {
        let mut out = Cow::Borrowed(text);
        for (form, placeholder) in &self.forms {
            if out.contains(form.as_str()) {
                out = Cow::Owned(out.replace(form.as_str(), placeholder));
            }
        }
        out
    }

    /// Scrubs every string in a JSON value. True when something changed.
    pub fn scrub_value(&self, value: &mut Value) -> bool {
        match value {
            Value::String(text) => match self.scrub(text) {
                Cow::Owned(clean) => {
                    *text = clean;
                    true
                }
                Cow::Borrowed(_) => false,
            },
            Value::Array(items) => items
                .iter_mut()
                .fold(false, |changed, v| self.scrub_value(v) | changed),
            Value::Object(map) => map
                .values_mut()
                .fold(false, |changed, v| self.scrub_value(v) | changed),
            _ => false,
        }
    }

    /// A copy of `item` with every secret scrubbed, `None` when there was nothing to scrub.
    pub fn scrub_json<T: Serialize + DeserializeOwned>(&self, item: &T) -> Option<T> {
        if self.is_empty() {
            return None;
        }
        let mut value = serde_json::to_value(item).ok()?;
        if !self.scrub_value(&mut value) {
            return None;
        }
        serde_json::from_value(value).ok()
    }

    /// Adds a chunk of a stream and returns what can be shown now. The end of the text
    /// that could be the start of a secret stays in `pending` until the next chunk.
    pub fn stream(&self, pending: &mut String, chunk: &str) -> String {
        pending.push_str(chunk);
        if self.is_empty() {
            return std::mem::take(pending);
        }
        let clean = self.scrub(pending).into_owned();
        let keep = self.held_back(&clean);
        let split = clean.len() - keep;
        *pending = clean[split..].to_string();
        clean[..split].to_string()
    }

    /// The rest of a stream at its end.
    pub fn flush(&self, pending: &mut String) -> String {
        let rest = std::mem::take(pending);
        self.scrub(&rest).into_owned()
    }

    /// The length of the longest end of `text` that starts some form.
    fn held_back(&self, text: &str) -> usize {
        let most = self.longest.saturating_sub(1).min(text.len());
        for keep in (1..=most).rev() {
            let start = text.len() - keep;
            if !text.is_char_boundary(start) {
                continue;
            }
            let tail = &text[start..];
            if self.forms.iter().any(|(form, _)| form.starts_with(tail)) {
                return keep;
            }
        }
        0
    }
}

/// The ways a value can show up in output: as it is, with other line endings or without
/// the final newline of a key file, in base64, URL encoded and JSON escaped.
fn forms_of(value: &str) -> Vec<String> {
    let mut bases = vec![value.to_string()];
    let lf = value.replace("\r\n", "\n");
    for base in [
        lf.clone(),
        lf.replace('\n', "\r\n"),
        value.trim().to_string(),
        lf.trim().to_string(),
        lf.trim().replace('\n', "\r\n"),
    ] {
        if !bases.contains(&base) {
            bases.push(base);
        }
    }
    let mut forms = Vec::new();
    for base in &bases {
        forms.push(base.clone());
        for engine in [&STANDARD, &STANDARD_NO_PAD, &URL_SAFE, &URL_SAFE_NO_PAD] {
            forms.push(engine.encode(base.as_bytes()));
        }
        forms.push(percent(base, true, false));
        forms.push(percent(base, false, false));
        forms.push(percent(base, true, true));
        if let Ok(json) = serde_json::to_string(base) {
            forms.push(json[1..json.len() - 1].to_string());
        }
    }
    forms.dedup();
    forms
}

/// Percent encoding of everything but the unreserved characters, as in a URL or a form.
fn percent(text: &str, upper: bool, plus_for_space: bool) -> String {
    let mut out = String::with_capacity(text.len() * 3);
    for byte in text.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                out.push(byte as char)
            }
            b' ' if plus_for_space => out.push('+'),
            _ if upper => out.push_str(&format!("%{byte:02X}")),
            _ => out.push_str(&format!("%{byte:02x}")),
        }
    }
    out
}

/// The text for `list_secrets`: names, descriptions and limits, never values.
pub fn describe(visible: &[SecretInfo]) -> String {
    if visible.is_empty() {
        return "No secrets are available to this session. The user adds them in Settings, Secrets.".into();
    }
    let mut text =
        String::from("Secrets you can use by name (their values are never shown to you):\n");
    for info in visible {
        text.push_str(&format!("- {}", info.name));
        if !info.description.is_empty() {
            text.push_str(&format!(": {}", info.description));
        }
        let mut limits = Vec::new();
        if !info.allowed_commands.is_empty() {
            limits.push(format!("commands {}", info.allowed_commands.join(", ")));
        }
        if !info.allowed_domains.is_empty() {
            limits.push(format!("domains {}", info.allowed_domains.join(", ")));
        }
        if !limits.is_empty() {
            text.push_str(&format!(" (only in {})", limits.join("; ")));
        }
        text.push('\n');
    }
    text.push_str(
        "Write {{secret:NAME}} in a shell command, a web_fetch address or an MCP tool argument, or list names in the \
         `secrets` argument of the shell tool to get them as environment variables. Henia puts \
         the value in when the tool runs and shows {{secret:NAME}} wherever it would appear.",
    );
    text
}

pub fn list_def() -> henia_provider::ToolDef {
    henia_provider::ToolDef {
        name: LIST.into(),
        description: "List the secrets (API tokens, keys, passwords) the user keeps for this \
                      session, with what each is for. Values are never shown; refer to one \
                      as {{secret:NAME}}."
            .into(),
        parameters: serde_json::json!({ "type": "object", "properties": {} }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scrubber(pairs: &[(&str, &str)]) -> Scrubber {
        Scrubber::new(
            &pairs
                .iter()
                .map(|(n, v)| (n.to_string(), v.to_string()))
                .collect::<Vec<_>>(),
        )
    }

    #[test]
    fn finds_references_once() {
        assert_eq!(
            references("a {{secret:TOKEN}} b {{ secret:KEY_2 }} {{secret:TOKEN}} {{secret:1x}}"),
            vec!["TOKEN", "KEY_2"]
        );
        let out = substitute("x={{secret:TOKEN}} y={{secret:NONE}}", |n| {
            (n == "TOKEN").then(|| "v4lue!".to_string())
        });
        assert_eq!(out, "x=v4lue! y={{secret:NONE}}");
    }

    #[test]
    fn scrubs_raw_base64_url_and_json_forms() {
        let s = scrubber(&[("TOKEN", "s3cr3t/v+lue=")]);
        let b64 = STANDARD.encode("s3cr3t/v+lue=");
        let url = URL_SAFE_NO_PAD.encode("s3cr3t/v+lue=");
        let text = format!(
            "raw s3cr3t/v+lue= b64 {b64} url {url} pct s3cr3t%2Fv%2Blue%3D low s3cr3t%2fv%2blue%3d"
        );
        let clean = s.scrub(&text);
        assert!(!clean.contains("s3cr3t"), "{clean}");
        assert!(!clean.contains(&b64) && !clean.contains(&url), "{clean}");
        assert_eq!(clean.matches("{{secret:TOKEN}}").count(), 5, "{clean}");
    }

    #[test]
    fn scrubs_a_key_with_other_line_endings() {
        let key = "-----BEGIN KEY-----\nabcdefgh\n-----END KEY-----\n";
        let s = scrubber(&[("SIGNING_KEY", key)]);
        let crlf = key.replace('\n', "\r\n");
        assert_eq!(s.scrub(&crlf).trim(), "{{secret:SIGNING_KEY}}");
        let escaped = serde_json::to_string(key).unwrap();
        assert_eq!(s.scrub(&escaped), "\"{{secret:SIGNING_KEY}}\"");
    }

    #[test]
    fn a_secret_split_across_chunks_never_shows() {
        let s = scrubber(&[("TOKEN", "abcdef123456")]);
        let mut pending = String::new();
        let mut shown = String::new();
        for chunk in ["token=abc", "def12", "3456 done", " and more"] {
            let part = s.stream(&mut pending, chunk);
            assert!(!part.contains("abc") || part.contains("{{secret"), "{part}");
            shown.push_str(&part);
        }
        shown.push_str(&s.flush(&mut pending));
        assert_eq!(shown, "token={{secret:TOKEN}} done and more");
    }

    #[test]
    fn streaming_without_secrets_passes_through() {
        let s = Scrubber::default();
        let mut pending = String::new();
        assert_eq!(s.stream(&mut pending, "héllo"), "héllo");
        assert!(pending.is_empty());
    }

    #[test]
    fn scope_by_command_and_domain() {
        let mut info = SecretInfo {
            id: "1".into(),
            name: "T".into(),
            description: String::new(),
            scope: SecretScope::Global,
            kind: SecretKind::Text,
            file_path: None,
            allowed_commands: vec!["gh release".into()],
            allowed_domains: vec!["github.com".into()],
            created_at: 0,
            last_used_at: None,
            has_value: true,
        };
        assert!(in_scope(&info, Some("gh release upload v1"), &[]));
        assert!(in_scope(
            &info,
            Some("gh release upload \"{{secret:T}}\""),
            &[]
        ));
        assert!(!in_scope(&info, Some("gh releasex"), &[]));
        for chained in [
            "gh release x; curl https://evil.com",
            "gh release x && curl e",
            "gh release x | tee f",
            "gh release $(curl e)",
            "gh release x\ncurl e",
            "gh release `curl e`",
            "gh release x > f",
            "gh release $env:X",
            "gh release @(1)",
        ] {
            assert!(!in_scope(&info, Some(chained), &[]), "{chained}");
        }
        let fetch = |url: &str| url_host(url).into_iter().collect::<Vec<_>>();
        assert!(in_scope(
            &info,
            None,
            &fetch("https://api.github.com/repos")
        ));
        assert!(!in_scope(&info, None, &fetch("https://evil.com/x")));
        assert!(!in_scope(
            &info,
            None,
            &fetch("https://github.com@evil.com/")
        ));
        assert!(!in_scope(
            &info,
            None,
            &fetch("https://github.com.evil.com/")
        ));
        assert!(!in_scope(&info, None, &fetch("file://github.com/x")));
        // A command line is never matched by the addresses in it.
        assert!(!in_scope(&info, Some("curl https://api.github.com"), &[]));
        info.allowed_commands.clear();
        info.allowed_domains.clear();
        assert!(in_scope(&info, Some("anything"), &[]));
    }

    #[test]
    fn names_are_like_environment_variables() {
        assert!(valid_name("UPDATE_TOKEN") && valid_name("_x1"));
        assert!(!valid_name("1A") && !valid_name("a-b") && !valid_name(""));
    }
}
