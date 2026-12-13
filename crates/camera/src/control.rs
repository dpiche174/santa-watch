//! Persistent WebSocket to the cloud: marks the camera online and carries live-view signaling.
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use santa_proto::{CameraToServer, ServerToCamera};
use tokio::sync::{broadcast, mpsc};
use tokio_tungstenite::tungstenite::{client::IntoClientRequest, Message};

use crate::{config::Config, live::LiveManager, source::Frame};

pub async fn run(cfg: Config, frames: broadcast::Sender<Frame>, fps: u32) {
    let mut backoff = Duration::from_secs(1);
    loop {
        match session(&cfg, &frames, fps).await {
            Ok(()) => backoff = Duration::from_secs(1),
            Err(e) => tracing::warn!("control connection error: {e:#}"),
        }
        tokio::time::sleep(backoff).await;
        backoff = (backoff * 2).min(Duration::from_secs(30));
    }
}

async fn session(cfg: &Config, frames: &broadcast::Sender<Frame>, fps: u32) -> anyhow::Result<()> {
    let mut req = cfg.ws_url().into_client_request()?;
    req.headers_mut()
        .insert("authorization", format!("Bearer {}", cfg.token).parse()?);
    let (ws, _) = tokio_tungstenite::connect_async(req).await?;
    tracing::info!("connected to cloud");
    let (mut tx, mut rx) = ws.split();
    let (out_tx, mut out_rx) = mpsc::unbounded_channel::<CameraToServer>();
    let mut live = LiveManager::new(frames.clone(), fps, cfg.ice_servers.clone(), out_tx);
    let mut ping = tokio::time::interval(Duration::from_secs(30));

    let result = loop {
        tokio::select! {
            Some(m) = out_rx.recv() => {
                if let Err(e) = tx.send(Message::Text(serde_json::to_string(&m)?.into())).await { break Err(e.into()) }
            }
            _ = ping.tick() => {
                if let Err(e) = tx.send(Message::Ping(Default::default())).await { break Err(e.into()) }
            }
            incoming = rx.next() => match incoming {
                Some(Ok(Message::Text(t))) => match serde_json::from_str::<ServerToCamera>(&t) {
                    Ok(m) => live.handle(m).await,
                    Err(e) => tracing::debug!("bad server message: {e}"),
                },
                Some(Ok(Message::Close(_))) | None => break Ok(()),
                Some(Err(e)) => break Err(e.into()),
                Some(Ok(_)) => {}
            },
        }
    };
    live.stop_all().await;
    result
}
