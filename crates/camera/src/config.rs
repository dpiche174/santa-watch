use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Config {
    pub server: String,
    pub camera_id: Uuid,
    pub token: String,
    /// `stun:host:port` or `turn:host:port|user|password`.
    #[serde(default = "default_ice")]
    pub ice_servers: Vec<String>,
}

fn default_ice() -> Vec<String> {
    vec!["stun:stun.l.google.com:19302".into()]
}

pub fn default_path() -> PathBuf {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
        .unwrap_or_else(|| PathBuf::from("."));
    base.join("santa-camera").join("config.json")
}

impl Config {
    pub fn load(path: &Path) -> Result<Self> {
        let data = std::fs::read(path).with_context(|| {
            format!(
                "reading {} (run `santa-camera register` first)",
                path.display()
            )
        })?;
        Ok(serde_json::from_slice(&data)?)
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::write(path, serde_json::to_vec_pretty(self)?)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
        }
        Ok(())
    }

    pub fn ws_url(&self) -> String {
        let base = self.server.trim_end_matches('/');
        let base = base
            .replacen("https://", "wss://", 1)
            .replacen("http://", "ws://", 1);
        format!("{base}/ws/camera")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ws_url_maps_scheme() {
        let c = |s: &str| Config {
            server: s.into(),
            camera_id: Uuid::nil(),
            token: String::new(),
            ice_servers: vec![],
        };
        assert_eq!(c("https://x.io/").ws_url(), "wss://x.io/ws/camera");
        assert_eq!(
            c("http://localhost:8080").ws_url(),
            "ws://localhost:8080/ws/camera"
        );
    }
}
