use std::collections::VecDeque;
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Utc};
use tokio::sync::{broadcast, mpsc};

use crate::{
    api::ApiClient,
    source::{encode_clip, Frame},
};

#[derive(Debug, Clone)]
pub struct Detection {
    pub at: DateTime<Utc>,
    pub confidence: f32,
}

pub struct RecorderConfig {
    pub fps: u32,
    pub pre_roll: Duration,
    pub post_roll: Duration,
}

/// Keeps a rolling buffer of frames; on a detection it reports the event right away and uploads
/// a clip made of the buffered pre-roll plus the post-roll that follows.
pub async fn run(
    mut frames: broadcast::Receiver<Frame>,
    mut detections: mpsc::Receiver<Detection>,
    cfg: RecorderConfig,
    api: Arc<ApiClient>,
) {
    let pre_frames = (cfg.pre_roll.as_secs_f32() * cfg.fps as f32).ceil() as usize;
    let post_frames = (cfg.post_roll.as_secs_f32() * cfg.fps as f32).ceil() as usize;
    let mut ring: VecDeque<Frame> = VecDeque::with_capacity(pre_frames + 1);
    // (clip frames so far, frames still to capture, pending event id)
    let mut active: Option<(
        Vec<Frame>,
        usize,
        tokio::task::JoinHandle<anyhow::Result<uuid::Uuid>>,
    )> = None;

    loop {
        tokio::select! {
            frame = frames.recv() => {
                let frame = match frame {
                    Ok(f) => f,
                    Err(broadcast::error::RecvError::Lagged(n)) => { tracing::warn!("recorder lagged by {n} frames"); continue }
                    Err(_) => return,
                };
                if let Some((clip, remaining, _)) = active.as_mut() {
                    clip.push(frame.clone());
                    *remaining = remaining.saturating_sub(1);
                    if *remaining == 0 {
                        let (clip, _, event) = active.take().unwrap();
                        let api = api.clone();
                        let fps = cfg.fps;
                        tokio::spawn(async move {
                            if let Err(e) = finish_clip(&api, clip, fps, event).await {
                                tracing::error!("clip upload failed: {e:#}");
                            }
                        });
                    }
                }
                ring.push_back(frame);
                while ring.len() > pre_frames {
                    ring.pop_front();
                }
            }
            det = detections.recv() => {
                let Some(det) = det else { return };
                if active.is_some() { continue }
                tracing::info!("Santa detected (confidence {:.2})", det.confidence);
                let api = api.clone();
                let event = tokio::spawn(async move { api.post_event(det.at, det.confidence).await });
                active = Some((ring.iter().cloned().collect(), post_frames, event));
            }
        }
    }
}

async fn finish_clip(
    api: &ApiClient,
    clip: Vec<Frame>,
    fps: u32,
    event: tokio::task::JoinHandle<anyhow::Result<uuid::Uuid>>,
) -> anyhow::Result<()> {
    let mp4 = encode_clip(&clip, fps).await?;
    let id = event.await??;
    tracing::info!("uploading clip ({} KiB) for event {id}", mp4.len() / 1024);
    api.upload_clip(id, mp4).await
}
