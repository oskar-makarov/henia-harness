//! Devices on the local network that announce themselves over mDNS: ESPHome nodes, Arduino
//! boards with network upload, MicroPython WebREPL, web servers of boards, MQTT brokers.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

/// What is looked for when the agent names nothing.
pub const SERVICES: [&str; 9] = [
    "_http._tcp",
    "_arduino._tcp",
    "_esphomelib._tcp",
    "_mqtt._tcp",
    "_ws._tcp",
    "_webrepl._tcp",
    "_ota._tcp",
    "_hap._tcp",
    "_workstation._tcp",
];

#[derive(Debug, Clone, PartialEq)]
pub struct Device {
    /// The instance name, `living-room` of `living-room._esphomelib._tcp.local.`.
    pub name: String,
    pub service: String,
    pub host: String,
    pub addresses: Vec<String>,
    pub port: u16,
    pub txt: BTreeMap<String, String>,
    /// What it probably is, from the service and its TXT record.
    pub kind: Option<String>,
}

/// `_http._tcp`, `_http._tcp.local` or `http` become `_http._tcp.local.`.
pub fn service_type(name: &str) -> Result<String, String> {
    let name = name.trim().trim_end_matches('.').trim_end_matches(".local");
    let full = if name.starts_with('_') {
        name.to_string()
    } else {
        format!("_{name}._tcp")
    };
    let ok = full.split('.').count() == 2
        && full.split('.').all(|p| p.starts_with('_') && p.len() > 1)
        && (full.ends_with("._tcp") || full.ends_with("._udp"));
    if ok {
        Ok(format!("{full}.local."))
    } else {
        Err(format!("`{name}` is not a service type like _http._tcp."))
    }
}

/// The instance name: the full name without its service type.
pub fn instance(fullname: &str, ty_domain: &str) -> String {
    fullname
        .strip_suffix(ty_domain)
        .unwrap_or(fullname)
        .trim_end_matches('.')
        .replace("\\032", " ")
        .to_string()
}

/// What a device probably is, from what it announces.
pub fn kind(service: &str, txt: &BTreeMap<String, String>) -> Option<String> {
    let get = |k: &str| txt.get(k).map(String::as_str).filter(|v| !v.is_empty());
    if service.starts_with("_esphomelib.") {
        let board = get("board").or(get("platform")).unwrap_or("ESP");
        let version = get("version")
            .map(|v| format!(", ESPHome {v}"))
            .unwrap_or_default();
        return Some(format!("ESPHome node ({board}{version})"));
    }
    if service.starts_with("_arduino.") {
        let board = get("board").unwrap_or("Arduino");
        let auth = if get("auth_upload") == Some("yes") {
            ", upload needs a password"
        } else {
            ""
        };
        return Some(format!("{board} with network upload{auth}"));
    }
    if service.starts_with("_webrepl.") {
        return Some("MicroPython WebREPL".into());
    }
    if service.starts_with("_mqtt.") {
        return Some("MQTT broker".into());
    }
    if service.starts_with("_ota.") {
        return Some("Over-the-air update service".into());
    }
    if let Some(board) = get("board").or(get("model")) {
        return Some(board.to_string());
    }
    None
}

impl Device {
    /// One line per device for the model and the user.
    pub fn line(&self) -> String {
        let address = self
            .addresses
            .iter()
            .find(|a| !a.contains(':'))
            .or(self.addresses.first())
            .cloned()
            .unwrap_or_else(|| self.host.clone());
        let mut line = format!(
            "{} ({}) at {}:{}",
            self.name,
            self.service.trim_end_matches(".local."),
            address,
            self.port
        );
        if let Some(kind) = &self.kind {
            line.push_str(&format!(", {kind}"));
        }
        if self.service.starts_with("_http.") || self.service.starts_with("_esphomelib.") {
            line.push_str(&format!(
                ", web: http://{address}:{}",
                if self.service.starts_with("_esphomelib.") {
                    80
                } else {
                    self.port
                }
            ));
        }
        if !self.txt.is_empty() {
            let txt: Vec<String> = self
                .txt
                .iter()
                .take(8)
                .map(|(k, v)| {
                    if v.is_empty() {
                        k.clone()
                    } else {
                        format!("{k}={v}")
                    }
                })
                .collect();
            line.push_str(&format!(" [{}]", txt.join(" ")));
        }
        line
    }
}

/// Listens for `listen` and gathers the devices announcing these services.
pub async fn discover(services: Vec<String>, listen: Duration) -> Result<Vec<Device>, String> {
    let types: Vec<String> = services
        .iter()
        .map(|s| service_type(s))
        .collect::<Result<_, _>>()?;
    tokio::task::spawn_blocking(move || {
        let daemon = mdns_sd::ServiceDaemon::new()
            .map_err(|e| format!("Cannot start mDNS discovery: {e}"))?;
        let receivers: Vec<_> = types.iter().filter_map(|t| daemon.browse(t).ok()).collect();
        let mut found: BTreeMap<String, Device> = BTreeMap::new();
        let started = Instant::now();
        while started.elapsed() < listen {
            let mut idle = true;
            for receiver in &receivers {
                while let Ok(event) = receiver.try_recv() {
                    idle = false;
                    if let mdns_sd::ServiceEvent::ServiceResolved(info) = event {
                        let txt: BTreeMap<String, String> = info
                            .txt_properties
                            .iter()
                            .map(|p| (p.key().to_string(), p.val_str().to_string()))
                            .collect();
                        let mut addresses: Vec<String> = info
                            .addresses
                            .iter()
                            .map(|a| a.to_ip_addr().to_string())
                            .collect();
                        addresses.sort();
                        found.insert(
                            info.fullname.clone(),
                            Device {
                                name: instance(&info.fullname, &info.ty_domain),
                                kind: kind(&info.ty_domain, &txt),
                                service: info.ty_domain.clone(),
                                host: info.host.trim_end_matches('.').to_string(),
                                addresses,
                                port: info.port,
                                txt,
                            },
                        );
                    }
                }
            }
            if idle {
                std::thread::sleep(Duration::from_millis(50));
            }
        }
        for t in &types {
            let _ = daemon.stop_browse(t);
        }
        let _ = daemon.shutdown();
        Ok(found.into_values().collect())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[cfg(test)]
mod tests {
    use super::*;

    fn txt(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    #[test]
    fn service_types_and_names() {
        assert_eq!(service_type("_http._tcp").unwrap(), "_http._tcp.local.");
        assert_eq!(
            service_type("_arduino._tcp.local.").unwrap(),
            "_arduino._tcp.local."
        );
        assert_eq!(
            service_type("esphomelib").unwrap(),
            "_esphomelib._tcp.local."
        );
        assert!(service_type("http.tcp").is_err());
        assert!(service_type("_a._b._tcp").is_err());
        assert_eq!(
            instance(
                "living\\032room._esphomelib._tcp.local.",
                "_esphomelib._tcp.local."
            ),
            "living room"
        );
    }

    #[test]
    fn devices_are_named_from_their_txt_records() {
        let esphome = kind(
            "_esphomelib._tcp.local.",
            &txt(&[
                ("board", "esp32dev"),
                ("version", "2024.6.1"),
                ("platform", "ESP32"),
            ]),
        );
        assert_eq!(
            esphome.as_deref(),
            Some("ESPHome node (esp32dev, ESPHome 2024.6.1)")
        );
        let arduino = kind(
            "_arduino._tcp.local.",
            &txt(&[
                ("board", "esp8266_nodemcu"),
                ("auth_upload", "yes"),
                ("tcp_check", "no"),
            ]),
        );
        assert_eq!(
            arduino.as_deref(),
            Some("esp8266_nodemcu with network upload, upload needs a password")
        );
        assert_eq!(
            kind("_webrepl._tcp.local.", &txt(&[])).as_deref(),
            Some("MicroPython WebREPL")
        );
        assert_eq!(kind("_http._tcp.local.", &txt(&[])), None);
        assert_eq!(
            kind("_http._tcp.local.", &txt(&[("model", "Shelly 1")])).as_deref(),
            Some("Shelly 1")
        );
        let device = Device {
            name: "kitchen".into(),
            service: "_esphomelib._tcp.local.".into(),
            host: "kitchen.local".into(),
            addresses: vec!["fe80::1".into(), "192.168.1.40".into()],
            port: 6053,
            txt: txt(&[("board", "esp32dev")]),
            kind: Some("ESPHome node (esp32dev)".into()),
        };
        assert_eq!(
            device.line(),
            "kitchen (_esphomelib._tcp) at 192.168.1.40:6053, ESPHome node (esp32dev), web: http://192.168.1.40:80 [board=esp32dev]"
        );
    }
}
