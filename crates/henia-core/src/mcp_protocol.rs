//! The two eras of the Model Context Protocol. Up to `2025-11-25` a connection opens with
//! an `initialize` handshake; since `2026-07-28` there is none, and every request says its
//! version, client and capabilities itself, over HTTP in headers too. Henia speaks both, as
//! a client (`mcp.rs`) and as a server (`bridge.rs`).

use base64::Engine as _;
use serde_json::{json, Value};

pub(crate) const MODERN: &str = "2026-07-28";
/// Versions with a handshake, newest first.
pub(crate) const LEGACY: [&str; 4] = ["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];

pub(crate) const HEADER_MISMATCH: i64 = -32020;
pub(crate) const MISSING_CAPABILITY: i64 = -32021;
pub(crate) const UNSUPPORTED_VERSION: i64 = -32022;

pub(crate) const VERSION_KEY: &str = "io.modelcontextprotocol/protocolVersion";
pub(crate) const CLIENT_KEY: &str = "io.modelcontextprotocol/clientInfo";
pub(crate) const CAPABILITIES_KEY: &str = "io.modelcontextprotocol/clientCapabilities";
pub(crate) const SERVER_KEY: &str = "io.modelcontextprotocol/serverInfo";

/// The parameters of a request with what the handshake used to say.
pub(crate) fn with_meta(mut params: Value) -> Value {
    params["_meta"][VERSION_KEY] = json!(MODERN);
    params["_meta"][CLIENT_KEY] = json!({ "name": "henia", "version": env!("CARGO_PKG_VERSION") });
    params["_meta"][CAPABILITIES_KEY] = json!({});
    params
}

/// The headers that repeat parts of a request's body.
pub(crate) fn headers(message: &Value) -> Vec<(String, String)> {
    let params = &message["params"];
    let version = params["_meta"][VERSION_KEY].as_str().unwrap_or(MODERN);
    let method = message["method"].as_str().unwrap_or_default();
    let mut headers = vec![
        ("mcp-protocol-version".to_string(), version.to_string()),
        ("mcp-method".to_string(), header_value(method)),
    ];
    if let Some(name) = named(message) {
        headers.push(("mcp-name".into(), header_value(name)));
    }
    headers
}

/// What `Mcp-Name` repeats, for the methods that have it.
pub(crate) fn named(message: &Value) -> Option<&str> {
    let params = &message["params"];
    match message["method"].as_str()? {
        "tools/call" | "prompts/get" => params["name"].as_str(),
        "resources/read" => params["uri"].as_str(),
        _ => None,
    }
}

/// A value as a header can carry it: plain ASCII, or marked Base64.
pub(crate) fn header_value(value: &str) -> String {
    let plain = value.chars().all(|c| c == '\t' || (' '..='~').contains(&c))
        && value.trim() == value
        && !(value.starts_with("=?base64?") && value.ends_with("?="));
    if plain {
        return value.to_string();
    }
    let coded = base64::engine::general_purpose::STANDARD.encode(value);
    format!("=?base64?{coded}?=")
}

/// The value behind a header, `None` when its Base64 is broken.
pub(crate) fn header_text(value: &str) -> Option<String> {
    let Some(coded) = value
        .strip_prefix("=?base64?")
        .and_then(|v| v.strip_suffix("?="))
    else {
        return Some(value.to_string());
    };
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(coded)
        .ok()?;
    String::from_utf8(bytes).ok()
}

/// A tool parameter the server wants repeated in a header: where it is, and its name.
type ParamHeader = (Vec<String>, String);

/// The parameters marked with `x-mcp-header`. `Err` says what is wrong with a mark: such a
/// tool must not be used over HTTP.
pub(crate) fn param_headers(schema: &Value) -> Result<Vec<ParamHeader>, String> {
    let mut found = Vec::new();
    walk(schema, &mut Vec::new(), true, &mut found)?;
    let mut names: Vec<String> = found.iter().map(|(_, n)| n.to_ascii_lowercase()).collect();
    names.sort();
    if names.windows(2).any(|pair| pair[0] == pair[1]) {
        return Err("two parameters share an x-mcp-header".into());
    }
    Ok(found)
}

/// `reachable`: only `properties` lead from the root to this schema.
fn walk(
    schema: &Value,
    path: &mut Vec<String>,
    reachable: bool,
    found: &mut Vec<ParamHeader>,
) -> Result<(), String> {
    if let Value::Array(list) = schema {
        return list.iter().try_for_each(|s| walk(s, path, false, found));
    }
    let Some(fields) = schema.as_object() else {
        return Ok(());
    };
    if let Some(mark) = fields.get("x-mcp-header") {
        let token = |c: char| c.is_ascii_alphanumeric() || "!#$%&'*+-.^_`|~".contains(c);
        let name = mark
            .as_str()
            .filter(|n| !n.is_empty() && n.chars().all(token))
            .ok_or_else(|| format!("x-mcp-header {mark} is not a header name"))?;
        let simple = matches!(
            fields.get("type").and_then(Value::as_str),
            Some("string" | "integer" | "boolean")
        );
        if !simple || !reachable || path.is_empty() {
            return Err(format!(
                "x-mcp-header {name} is on a parameter that cannot have it"
            ));
        }
        found.push((path.clone(), name.to_string()));
    }
    for (key, value) in fields {
        match key.as_str() {
            // Values, not schemas.
            "enum" | "const" | "default" | "examples" | "x-mcp-header" => {}
            "properties" => {
                for (name, property) in value.as_object().into_iter().flatten() {
                    path.push(name.clone());
                    walk(property, path, reachable, found)?;
                    path.pop();
                }
            }
            "$defs" | "definitions" | "patternProperties" | "dependentSchemas" => {
                for part in value.as_object().into_iter().flatten().map(|(_, v)| v) {
                    walk(part, path, false, found)?;
                }
            }
            _ => walk(value, path, false, found)?,
        }
    }
    Ok(())
}

/// The `Mcp-Param-*` headers of a call with these arguments.
pub(crate) fn argument_headers(marked: &[ParamHeader], arguments: &Value) -> Vec<(String, String)> {
    marked
        .iter()
        .filter_map(|(path, name)| {
            let value = path.iter().try_fold(arguments, |at, key| at.get(key))?;
            let text = match value {
                Value::String(text) => text.clone(),
                Value::Bool(_) | Value::Number(_) => value.to_string(),
                _ => return None,
            };
            Some((format!("mcp-param-{name}"), header_value(&text)))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn header_values_follow_the_examples_of_the_specification() {
        for (value, header) in [
            ("us-west1", "us-west1"),
            ("Hello, 世界", "=?base64?SGVsbG8sIOS4lueVjA==?="),
            (" padded ", "=?base64?IHBhZGRlZCA=?="),
            ("line1\nline2", "=?base64?bGluZTEKbGluZTI=?="),
            ("=?base64?literal?=", "=?base64?PT9iYXNlNjQ/bGl0ZXJhbD89?="),
        ] {
            assert_eq!(header_value(value), header);
            assert_eq!(header_text(header).as_deref(), Some(value));
        }
        assert_eq!(header_text("=?base64?*?="), None);
    }

    #[test]
    fn marked_parameters_become_headers() {
        let schema = json!({ "type": "object", "properties": {
            "region": { "type": "string", "x-mcp-header": "Region" },
            "where": { "type": "object", "properties": { "shard": { "type": "integer", "x-mcp-header": "Shard" } } },
            "x-mcp-header": { "type": "string" }
        } });
        let marked = param_headers(&schema).unwrap();
        let headers =
            argument_headers(&marked, &json!({ "region": "eu", "where": { "shard": 4 } }));
        assert_eq!(headers.len(), 2);
        assert!(headers.contains(&("mcp-param-Shard".into(), "4".into())));
        assert!(argument_headers(&marked, &json!({ "region": null })).is_empty());

        let property = |schema: Value| json!({ "type": "object", "properties": { "a": schema } });
        for bad in [
            property(json!({ "type": "string", "x-mcp-header": "" })),
            property(json!({ "type": "string", "x-mcp-header": "a b" })),
            property(json!({ "type": "number", "x-mcp-header": "A" })),
            property(
                json!({ "type": "array", "items": { "type": "string", "x-mcp-header": "A" } }),
            ),
            json!({ "anyOf": [property(json!({ "type": "string", "x-mcp-header": "A" }))] }),
            json!({ "type": "object", "properties": {
                "a": { "type": "string", "x-mcp-header": "A" },
                "b": { "type": "string", "x-mcp-header": "a" } } }),
        ] {
            assert!(param_headers(&bad).is_err(), "{bad}");
        }
    }
}
