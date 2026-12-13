use anyhow::{Context, Result};
use chrono::{DateTime, Utc};
use santa_proto::*;
use uuid::Uuid;

use crate::config::Config;

#[derive(Clone)]
pub struct ApiClient {
    http: reqwest::Client,
    base: String,
    token: String,
}

/// Exchanges a registration code (created in the app) for a camera token.
pub async fn register(server: &str, code: &str) -> Result<Config> {
    let resp = reqwest::Client::new()
        .post(format!(
            "{}/api/cameras/register",
            server.trim_end_matches('/')
        ))
        .json(&RegisterCameraRequest {
            registration_code: code.trim().to_string(),
        })
        .send()
        .await?;
    if resp.status() == reqwest::StatusCode::NOT_FOUND {
        anyhow::bail!("registration code is invalid or already used");
    }
    let r: RegisterCameraResponse = resp.error_for_status()?.json().await?;
    Ok(Config {
        server: server.trim_end_matches('/').to_string(),
        camera_id: r.camera_id,
        token: r.token,
        ice_servers: vec!["stun:stun.l.google.com:19302".into()],
    })
}

impl ApiClient {
    pub fn new(cfg: &Config) -> Self {
        Self {
            http: reqwest::Client::new(),
            base: cfg.server.trim_end_matches('/').to_string(),
            token: cfg.token.clone(),
        }
    }

    pub async fn post_event(&self, detected_at: DateTime<Utc>, confidence: f32) -> Result<Uuid> {
        let r: CreateEventResponse = self
            .http
            .post(format!("{}/api/camera/events", self.base))
            .bearer_auth(&self.token)
            .json(&CreateEventRequest {
                detected_at,
                confidence,
            })
            .send()
            .await?
            .error_for_status()
            .context("posting event")?
            .json()
            .await?;
        Ok(r.id)
    }

    pub async fn upload_clip(&self, event_id: Uuid, clip: Vec<u8>) -> Result<()> {
        self.http
            .put(format!("{}/api/camera/events/{event_id}/clip", self.base))
            .bearer_auth(&self.token)
            .header("content-type", "video/mp4")
            .body(clip)
            .send()
            .await?
            .error_for_status()
            .context("uploading clip")?;
        Ok(())
    }
}
