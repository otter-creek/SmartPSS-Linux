//! Non-secret profile persistence (XDG config) and secure password storage via Secret Portal (`oo7`).

use nvr_proto::NvrConfig;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::PathBuf;

const SECRET_APP_ATTR: &str = "smartpss-linux";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConnectionProfile {
    pub host: String,
    pub http_port: u16,
    pub rtsp_port: u16,
    pub username: String,
}

impl Default for ConnectionProfile {
    fn default() -> Self {
        Self {
            host: "192.168.1.100".into(),
            http_port: 80,
            rtsp_port: 554,
            username: "admin".into(),
        }
    }
}

fn profile_path() -> PathBuf {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
        .unwrap_or_else(|| PathBuf::from("."));
    base.join("smartpss-linux").join("profile.json")
}

pub fn load_profile() -> ConnectionProfile {
    let path = profile_path();
    std::fs::read_to_string(path)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

pub fn save_profile(profile: &ConnectionProfile) {
    let path = profile_path();
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(json) = serde_json::to_string_pretty(profile) {
        let _ = std::fs::write(path, json);
    }
}

/// Store NVR password securely in the Flatpak Secret Portal / system keyring.
pub async fn store_password(cfg: &NvrConfig) -> Result<(), String> {
    let keyring = oo7::Keyring::new().await.map_err(|e| e.to_string())?;
    let mut attrs = HashMap::new();
    attrs.insert("app", SECRET_APP_ATTR);
    attrs.insert("host", cfg.host.as_str());
    attrs.insert("username", cfg.username.as_str());

    keyring
        .create_item(
            &format!("SmartPSS-Linux ({}@{})", cfg.username, cfg.host),
            &attrs,
            cfg.password.as_bytes(),
            true,
        )
        .await
        .map_err(|e| e.to_string())
}

/// Retrieve a previously saved password from the system keyring if available.
pub async fn load_password(host: &str, username: &str) -> Option<String> {
    let keyring = oo7::Keyring::new().await.ok()?;
    let mut attrs = HashMap::new();
    attrs.insert("app", SECRET_APP_ATTR);
    attrs.insert("host", host);
    attrs.insert("username", username);

    let items = keyring.search_items(&attrs).await.ok()?;
    let item = items.first()?;
    let secret = item.secret().await.ok()?;
    String::from_utf8(secret.as_bytes().to_vec()).ok()
}
