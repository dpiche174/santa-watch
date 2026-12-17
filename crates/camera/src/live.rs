//! Live viewing: answers WebRTC offers relayed by the cloud and streams the camera as VP8.
use std::collections::HashMap;
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{bail, Context, Result};
use bytes::Bytes;
use santa_proto::{CameraToServer, ServerToCamera};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::Command;
use tokio::sync::{broadcast, mpsc, watch};
use uuid::Uuid;
use webrtc::api::interceptor_registry::register_default_interceptors;
use webrtc::api::media_engine::{MediaEngine, MIME_TYPE_VP8};
use webrtc::api::APIBuilder;
use webrtc::ice_transport::ice_candidate::RTCIceCandidateInit;
use webrtc::ice_transport::ice_server::RTCIceServer;
use webrtc::interceptor::registry::Registry;
use webrtc::media::Sample;
use webrtc::peer_connection::configuration::RTCConfiguration;
use webrtc::peer_connection::peer_connection_state::RTCPeerConnectionState;
use webrtc::peer_connection::sdp::session_description::RTCSessionDescription;
use webrtc::peer_connection::RTCPeerConnection;
use webrtc::rtp_transceiver::rtp_codec::RTCRtpCodecCapability;
use webrtc::track::track_local::track_local_static_sample::TrackLocalStaticSample;
use webrtc::track::track_local::TrackLocal;

use crate::source::{ffmpeg_bin, Frame};

struct Session {
    pc: Arc<RTCPeerConnection>,
    stop: watch::Sender<bool>,
}

pub struct LiveManager {
    frames: broadcast::Sender<Frame>,
    fps: u32,
    ice_servers: Vec<String>,
    out: mpsc::UnboundedSender<CameraToServer>,
    sessions: HashMap<Uuid, Session>,
    pending: PendingCandidates,
}

fn parse_ice(s: &str) -> RTCIceServer {
    let mut parts = s.split('|');
    let url = parts.next().unwrap_or_default().to_string();
    RTCIceServer {
        urls: vec![url],
        username: parts.next().unwrap_or_default().to_string(),
        credential: parts.next().unwrap_or_default().to_string(),
    }
}

impl LiveManager {
    pub fn new(
        frames: broadcast::Sender<Frame>,
        fps: u32,
        ice_servers: Vec<String>,
        out: mpsc::UnboundedSender<CameraToServer>,
    ) -> Self {
        Self {
            frames,
            fps,
            ice_servers,
            out,
            sessions: HashMap::new(),
            pending: PendingCandidates::default(),
        }
    }

    pub async fn handle(&mut self, msg: ServerToCamera) {
        match msg {
            ServerToCamera::LiveOffer { session_id, sdp } => {
                self.stop(session_id).await;
                if let Err(e) = self.start(session_id, sdp).await {
                    tracing::error!("live session {session_id} failed: {e:#}");
                    let _ = self.out.send(CameraToServer::LiveError {
                        session_id,
                        message: format!("{e:#}"),
                    });
                }
            }
            ServerToCamera::LiveCandidate {
                session_id,
                candidate,
            } => {
                match self.sessions.get(&session_id) {
                    Some(s) => add_candidate(&s.pc, &candidate).await,
                    // Offer not processed yet: hold the candidate until the remote description is set.
                    None => self.pending.push(session_id, candidate),
                }
            }
            ServerToCamera::LiveStop { session_id } => {
                self.pending.take(session_id);
                self.stop(session_id).await
            }
        }
    }

    pub async fn stop_all(&mut self) {
        let ids: Vec<_> = self.sessions.keys().copied().collect();
        for id in ids {
            self.stop(id).await;
        }
    }

    async fn stop(&mut self, id: Uuid) {
        if let Some(s) = self.sessions.remove(&id) {
            let _ = s.stop.send(true);
            let _ = s.pc.close().await;
        }
    }

    async fn start(&mut self, session_id: Uuid, offer_sdp: String) -> Result<()> {
        let mut media = MediaEngine::default();
        media.register_default_codecs()?;
        let registry = register_default_interceptors(Registry::new(), &mut media)?;
        let api = APIBuilder::new()
            .with_media_engine(media)
            .with_interceptor_registry(registry)
            .build();
        let config = RTCConfiguration {
            ice_servers: self.ice_servers.iter().map(|s| parse_ice(s)).collect(),
            ..Default::default()
        };
        let pc = Arc::new(api.new_peer_connection(config).await?);

        let track = Arc::new(TrackLocalStaticSample::new(
            RTCRtpCodecCapability {
                mime_type: MIME_TYPE_VP8.to_owned(),
                ..Default::default()
            },
            "video".into(),
            "santa-camera".into(),
        ));
        let sender = pc
            .add_track(Arc::clone(&track) as Arc<dyn TrackLocal + Send + Sync>)
            .await?;
        // RTCP must be read for interceptors to work.
        tokio::spawn(async move {
            let mut buf = vec![0u8; 1500];
            while sender.read(&mut buf).await.is_ok() {}
        });

        let out = self.out.clone();
        pc.on_ice_candidate(Box::new(move |c| {
            let out = out.clone();
            Box::pin(async move {
                if let Some(c) = c {
                    if let Ok(init) = c.to_json() {
                        if let Ok(candidate) = serde_json::to_string(&init) {
                            let _ = out.send(CameraToServer::LiveCandidate {
                                session_id,
                                candidate,
                            });
                        }
                    }
                }
            })
        }));

        let (stop_tx, stop_rx) = watch::channel(false);
        let started = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let frames = self.frames.clone();
        let fps = self.fps;
        let stop_for_state = stop_tx.clone();
        pc.on_peer_connection_state_change(Box::new(move |state| {
            let (track, frames, stop_rx, started) = (
                track.clone(),
                frames.clone(),
                stop_rx.clone(),
                started.clone(),
            );
            let stop_tx = stop_for_state.clone();
            Box::pin(async move {
                match state {
                    // Start encoding on connect so the viewer's first frame is a keyframe.
                    RTCPeerConnectionState::Connected
                        if !started.swap(true, std::sync::atomic::Ordering::SeqCst) =>
                    {
                        tokio::spawn(async move {
                            if let Err(e) =
                                stream_vp8(track, frames.subscribe(), fps, stop_rx).await
                            {
                                tracing::warn!("live stream ended: {e:#}");
                            }
                        });
                    }
                    RTCPeerConnectionState::Failed
                    | RTCPeerConnectionState::Closed
                    | RTCPeerConnectionState::Disconnected => {
                        let _ = stop_tx.send(true);
                    }
                    _ => {}
                }
            })
        }));

        pc.set_remote_description(RTCSessionDescription::offer(offer_sdp)?)
            .await?;
        let answer = pc.create_answer(None).await?;
        pc.set_local_description(answer.clone()).await?;
        let _ = self.out.send(CameraToServer::LiveAnswer {
            session_id,
            sdp: answer.sdp,
        });
        for c in self.pending.take(session_id) {
            add_candidate(&pc, &c).await;
        }
        self.sessions
            .insert(session_id, Session { pc, stop: stop_tx });
        Ok(())
    }
}

async fn add_candidate(pc: &RTCPeerConnection, candidate: &str) {
    match serde_json::from_str::<RTCIceCandidateInit>(candidate) {
        Ok(c) => {
            if let Err(e) = pc.add_ice_candidate(c).await {
                tracing::debug!("add_ice_candidate: {e}");
            }
        }
        Err(e) => tracing::debug!("bad candidate: {e}"),
    }
}

/// Candidates received for sessions whose offer has not been applied yet.
#[derive(Default)]
struct PendingCandidates(HashMap<Uuid, Vec<String>>);

impl PendingCandidates {
    const MAX_SESSIONS: usize = 16;

    fn push(&mut self, id: Uuid, candidate: String) {
        if !self.0.contains_key(&id) && self.0.len() >= Self::MAX_SESSIONS {
            return;
        }
        self.0.entry(id).or_default().push(candidate);
    }

    fn take(&mut self, id: Uuid) -> Vec<String> {
        self.0.remove(&id).unwrap_or_default()
    }
}

/// Encodes camera frames to VP8 with ffmpeg and writes them to the WebRTC track.
async fn stream_vp8(
    track: Arc<TrackLocalStaticSample>,
    mut frames: broadcast::Receiver<Frame>,
    fps: u32,
    mut stop: watch::Receiver<bool>,
) -> Result<()> {
    let mut child = Command::new(ffmpeg_bin())
        .args([
            "-hide_banner",
            "-loglevel",
            "error",
            "-f",
            "image2pipe",
            "-framerate",
            &fps.to_string(),
            "-c:v",
            "mjpeg",
            "-i",
            "-",
        ])
        .args([
            "-c:v",
            "libvpx",
            "-deadline",
            "realtime",
            "-cpu-used",
            "8",
            "-b:v",
            "1M",
            "-g",
            &(fps * 2).to_string(),
            "-an",
            "-f",
            "ivf",
            "-",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .context("starting ffmpeg for live stream")?;
    let mut stdin = child.stdin.take().unwrap();
    let mut stdout = child.stdout.take().unwrap();

    let feeder = tokio::spawn(async move {
        loop {
            match frames.recv().await {
                Ok(f) => {
                    if stdin.write_all(&f).await.is_err() {
                        break;
                    }
                }
                Err(broadcast::error::RecvError::Lagged(_)) => continue,
                Err(_) => break,
            }
        }
    });

    let result = async {
        let mut header = [0u8; 32];
        tokio::select! {
            result = stdout.read_exact(&mut header) => { result.context("reading IVF header")?; }
            _ = stop.changed() => return Ok(()),
        }
        if &header[0..4] != b"DKIF" {
            bail!("ffmpeg did not produce IVF output");
        }
        let duration = Duration::from_millis(1000 / fps as u64);
        loop {
            let mut fh = [0u8; 12];
            tokio::select! {
                r = stdout.read_exact(&mut fh) => { r?; }
                _ = stop.changed() => return Ok(()),
            }
            let len = u32::from_le_bytes(fh[0..4].try_into().unwrap()) as usize;
            if len > 8 * 1024 * 1024 {
                bail!("implausible frame size {len}");
            }
            let mut data = vec![0u8; len];
            tokio::select! {
                result = stdout.read_exact(&mut data) => { result?; }
                _ = stop.changed() => return Ok(()),
            }
            track
                .write_sample(&Sample {
                    data: Bytes::from(data),
                    duration,
                    ..Default::default()
                })
                .await?;
        }
    }
    .await;
    feeder.abort();
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn candidates_before_offer_are_kept_in_order_and_released_once() {
        let mut p = PendingCandidates::default();
        let (a, b) = (Uuid::new_v4(), Uuid::new_v4());
        p.push(a, "1".into());
        p.push(b, "x".into());
        p.push(a, "2".into());
        assert_eq!(p.take(a), vec!["1", "2"]);
        assert!(p.take(a).is_empty());
        assert_eq!(p.take(b), vec!["x"]);
    }

    #[test]
    fn pending_sessions_are_bounded() {
        let mut p = PendingCandidates::default();
        for _ in 0..PendingCandidates::MAX_SESSIONS + 5 {
            p.push(Uuid::new_v4(), "c".into());
        }
        assert_eq!(p.0.len(), PendingCandidates::MAX_SESSIONS);
    }
}
