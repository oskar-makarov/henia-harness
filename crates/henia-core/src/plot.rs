//! Numbers in a line of serial output or an MQTT payload, for the live chart: `key:value`
//! (or `key=value`) pairs like the Arduino plotter reads them, a line of plain numbers
//! separated by commas, spaces or tabs (CSV), or a flat JSON object.

use henia_protocol::PlotValue;
use serde_json::Value;

/// At most this many series from one line: more is a table, not a chart.
const MAX_VALUES: usize = 16;

fn number(text: &str) -> Option<f64> {
    let text = text.trim();
    // `inf`, `nan` and `0x1F` parse in Rust or mean something else in a log.
    if text.is_empty() || !text.starts_with(|c: char| c.is_ascii_digit() || "+-.".contains(c)) {
        return None;
    }
    text.parse::<f64>().ok().filter(|n| n.is_finite())
}

/// A name for a series: starts with a letter or `_`, then letters, digits, `_`, `.`, `-`
/// or spaces inside (so `12:30:05` is a time, not a value named 12).
fn key(text: &str) -> Option<&str> {
    let text = text.trim();
    let first = text.chars().next()?;
    if !(first.is_alphabetic() || first == '_') || text.len() > 40 {
        return None;
    }
    text.chars()
        .all(|c| c.is_alphanumeric() || "_.- ".contains(c))
        .then_some(text)
}

/// The value of a pair: a number, maybe followed by a unit (`21.5C`, `21.5 %`).
fn value(text: &str) -> Option<f64> {
    let text = text.trim();
    let end = text
        .char_indices()
        .find(|&(i, c)| {
            !(c.is_ascii_digit() || c == '.' || ((c == '-' || c == '+') && i == 0) || c == 'e')
        })
        .map(|(i, _)| i)
        .unwrap_or(text.len());
    let (head, unit) = text.split_at(end);
    let unit = unit.trim();
    if unit.len() > 4 || !unit.chars().all(|c| c.is_alphabetic() || "%°/".contains(c)) {
        return None;
    }
    number(head)
}

/// The numbers of one line, or none when it is ordinary text.
pub fn parse(line: &str) -> Vec<PlotValue> {
    let line = line.trim();
    if line.is_empty() || line.len() > 400 {
        return Vec::new();
    }
    if line.starts_with('{') {
        return json_values("", &serde_json::from_str(line).unwrap_or(Value::Null));
    }
    if line.contains(':') || line.contains('=') {
        return pairs(line);
    }
    // Plain numbers: every field must be one.
    let fields: Vec<&str> = line
        .split([',', ';', '\t', ' '])
        .filter(|f| !f.trim().is_empty())
        .collect();
    if fields.is_empty() || fields.len() > MAX_VALUES {
        return Vec::new();
    }
    let numbers: Option<Vec<f64>> = fields.iter().map(|f| number(f)).collect();
    numbers
        .map(|numbers| {
            numbers
                .into_iter()
                .enumerate()
                .map(|(i, value)| PlotValue {
                    key: format!("v{}", i + 1),
                    value,
                })
                .collect()
        })
        .unwrap_or_default()
}

/// `a:1,b:2`, `a:1 b:2`, `a=1; b=2`, `Temp: 21.5 C`. Every pair must parse, else the
/// line is text (`ESP-ROM:esp32s3-20210327`, `rst:0x1 (POWERON)`).
fn pairs(line: &str) -> Vec<PlotValue> {
    let mut out = Vec::new();
    // Split on separators that are not inside a pair: commas, semicolons and tabs; then
    // pairs separated only by spaces (`a:1 b:2`).
    for chunk in line
        .split([',', ';', '\t'])
        .filter(|c| !c.trim().is_empty())
    {
        let mut rest = chunk.trim();
        while !rest.is_empty() {
            let Some(at) = rest.find([':', '=']) else {
                return Vec::new();
            };
            let Some(name) = key(&rest[..at]) else {
                return Vec::new();
            };
            let after = rest[at + 1..].trim_start();
            // The value runs to the next "name:" or the end.
            let next = after
                .char_indices()
                .filter(|&(i, c)| c == ' ' && i > 0)
                .map(|(i, _)| i)
                .find(|&i| {
                    let tail = after[i..].trim_start();
                    tail.find([':', '='])
                        .is_some_and(|j| key(&tail[..j]).is_some_and(|k| !k.contains(' ')))
                });
            let (text, tail) = match next {
                Some(i) => (&after[..i], after[i..].trim_start()),
                None => (after, ""),
            };
            let Some(value) = value(text) else {
                return Vec::new();
            };
            out.push(PlotValue {
                key: name.to_string(),
                value,
            });
            if out.len() > MAX_VALUES {
                return Vec::new();
            }
            rest = tail;
        }
    }
    out
}

/// Numbers in a JSON value: `{"temp":21.5,"env":{"hum":40}}` gives `temp` and `env.hum`.
/// A bare number is named `name`.
pub fn json_values(name: &str, value: &Value) -> Vec<PlotValue> {
    let mut out = Vec::new();
    fn walk(prefix: &str, value: &Value, out: &mut Vec<PlotValue>, depth: usize) {
        if out.len() >= MAX_VALUES || depth > 3 {
            return;
        }
        match value {
            Value::Number(n) => {
                if let Some(value) = n.as_f64().filter(|v| v.is_finite()) {
                    out.push(PlotValue {
                        key: if prefix.is_empty() {
                            "value".into()
                        } else {
                            prefix.to_string()
                        },
                        value,
                    });
                }
            }
            Value::Bool(b) => out.push(PlotValue {
                key: if prefix.is_empty() {
                    "value".into()
                } else {
                    prefix.to_string()
                },
                value: f64::from(u8::from(*b)),
            }),
            Value::Object(map) => {
                for (k, v) in map {
                    let key = if prefix.is_empty() {
                        k.clone()
                    } else {
                        format!("{prefix}.{k}")
                    };
                    walk(&key, v, out, depth + 1);
                }
            }
            _ => {}
        }
    }
    walk(name, value, &mut out, 0);
    out
}

/// Numbers in an MQTT payload: JSON, `key:value` text, or one bare number named after the
/// last part of the topic.
pub fn payload(topic: &str, payload: &str) -> Vec<PlotValue> {
    let name = topic.rsplit('/').next().unwrap_or(topic);
    let trimmed = payload.trim();
    if let Some(value) = number(trimmed) {
        return vec![PlotValue {
            key: name.to_string(),
            value,
        }];
    }
    if trimmed.starts_with('{') {
        return json_values("", &serde_json::from_str(trimmed).unwrap_or(Value::Null));
    }
    parse(trimmed)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kv(line: &str) -> Vec<(String, f64)> {
        parse(line).into_iter().map(|v| (v.key, v.value)).collect()
    }

    fn pairs_of(list: &[(&str, f64)]) -> Vec<(String, f64)> {
        list.iter().map(|(k, v)| (k.to_string(), *v)).collect()
    }

    #[test]
    fn arduino_plotter_pairs() {
        assert_eq!(
            kv("temp:21.5,hum:40"),
            pairs_of(&[("temp", 21.5), ("hum", 40.0)])
        );
        assert_eq!(
            kv("temp:21.5 hum:40"),
            pairs_of(&[("temp", 21.5), ("hum", 40.0)])
        );
        assert_eq!(kv("a=1; b=-2.5e3"), pairs_of(&[("a", 1.0), ("b", -2500.0)]));
        assert_eq!(kv("Temp: 21.5 C"), pairs_of(&[("Temp", 21.5)]));
        assert_eq!(
            kv("angle:90°\tspeed:12%"),
            pairs_of(&[("angle", 90.0), ("speed", 12.0)])
        );
        assert_eq!(kv("sensor 1:3.3"), pairs_of(&[("sensor 1", 3.3)]));
    }

    #[test]
    fn csv_and_spaces() {
        assert_eq!(
            kv("1.0,2,3"),
            pairs_of(&[("v1", 1.0), ("v2", 2.0), ("v3", 3.0)])
        );
        assert_eq!(kv("512 1023"), pairs_of(&[("v1", 512.0), ("v2", 1023.0)]));
        assert_eq!(kv("-4\t5"), pairs_of(&[("v1", -4.0), ("v2", 5.0)]));
        assert_eq!(kv("42"), pairs_of(&[("v1", 42.0)]));
    }

    #[test]
    fn ordinary_text_is_not_plotted() {
        for line in [
            "",
            "Connecting to WiFi 3",
            "ESP-ROM:esp32s3-20210327",
            "rst:0x1 (POWERON),boot:0x8 (SPI_FAST_FLASH_BOOT)",
            "12:30:05 started",
            "ets Jun  8 2016 00:22:57",
            "IP: 192.168.1.20",
            "nan",
            "inf,1",
            "0x1F",
            "load:0x3fff0030,len:1184",
            "Hello, world!",
        ] {
            assert!(parse(line).is_empty(), "{line:?} gave {:?}", parse(line));
        }
    }

    #[test]
    fn json_lines_and_mqtt_payloads() {
        assert_eq!(
            kv(r#"{"temp":21.5,"env":{"hum":40},"on":true,"name":"x"}"#),
            // Keys come in name order.
            pairs_of(&[("env.hum", 40.0), ("on", 1.0), ("temp", 21.5)])
        );
        let named = |p: Vec<PlotValue>| -> Vec<(String, f64)> {
            p.into_iter().map(|v| (v.key, v.value)).collect()
        };
        assert_eq!(
            named(payload("home/kitchen/temperature", " 22.75 ")),
            pairs_of(&[("temperature", 22.75)])
        );
        assert_eq!(
            named(payload("sensors/1", r#"{"co2": 612}"#)),
            pairs_of(&[("co2", 612.0)])
        );
        assert_eq!(
            named(payload("x", "volts:3.30 amps:0.12")),
            pairs_of(&[("volts", 3.3), ("amps", 0.12)])
        );
        assert!(payload("status", "online").is_empty());
    }
}
