//! Rust core of the Android app, exposed to Kotlin through UniFFI.
//!
//! All methods are blocking (they run on an internal Tokio runtime); call them from a
//! background dispatcher on the Kotlin side.
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use santa_proto as p;
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::{client::IntoClientRequest, Message};

uniffi::setup_scaffolding!();

#[derive(Debug, thiserror::Error, uniffi::Error)]
pub enum SantaError {
    #[error("network error: {0}")]
    Network(String),
    #[error("unauthorized: check the server token")]
    Unauthorized,
    #[error("not found")]
    NotFound,
    #[error("invalid input: {0}")]
    Invalid(String),
}

impl From<reqwest::Error> for SantaError {
    fn from(e: reqwest::Error) -> Self {
        SantaError::Network(e.to_string())
    }
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct Camera {
    pub id: String,
    pub name: String,
    pub registered: bool,
    pub online: bool,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct SantaEvent {
    pub id: String,
    pub camera_id: String,
    pub camera_name: String,
    pub detected_at_millis: i64,
    pub confidence: f32,
    pub has_clip: bool,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct NewCamera {
    pub camera: Camera,
    /// To be typed on the camera: `santa-camera register --code <code>`.
    pub registration_code: String,
}

impl From<p::Camera> for Camera {
    fn from(c: p::Camera) -> Self {
        Self {
            id: c.id.to_string(),
            name: c.name,
            registered: c.registered,
            online: c.online,
        }
    }
}

impl From<p::SantaEvent> for SantaEvent {
    fn from(e: p::SantaEvent) -> Self {
        Self {
            id: e.id.to_string(),
            camera_id: e.camera_id.to_string(),
            camera_name: e.camera_name,
            detected_at_millis: e.detected_at.timestamp_millis(),
            confidence: e.confidence,
            has_clip: e.has_clip,
        }
    }
}

/// Implemented in Kotlin; called from a background thread.
#[uniffi::export(with_foreign)]
pub trait AppListener: Send + Sync {
    fn on_connection(&self, connected: bool);
    fn on_event(&self, event: SantaEvent);
    fn on_clip_ready(&self, event: SantaEvent);
    fn on_camera_status(&self, camera_id: String, online: bool);
    fn on_live_answer(&self, camera_id: String, session_id: String, sdp: String);
    fn on_live_candidate(&self, camera_id: String, session_id: String, candidate: String);
    fn on_live_error(&self, camera_id: String, session_id: String, message: String);
}

#[derive(uniffi::Object)]
pub struct SantaClient {
    rt: tokio::runtime::Runtime,
    http: reqwest::Client,
    base: String,
    token: String,
    listener_task: Mutex<Option<tokio::task::JoinHandle<()>>>,
    signal_tx: Mutex<Option<mpsc::UnboundedSender<p::AppToServer>>>,
}

fn parse_uuid(s: &str) -> Result<uuid::Uuid, SantaError> {
    uuid::Uuid::parse_str(s).map_err(|e| SantaError::Invalid(e.to_string()))
}

#[uniffi::export]
impl SantaClient {
    #[uniffi::constructor]
    pub fn new(server_url: String, token: String) -> Result<Arc<Self>, SantaError> {
        // Ignore the error if a provider was already installed.
        #[allow(deprecated)]
        let _ = rustls::crypto::ring::default_provider().install_default();
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .map_err(|e| SantaError::Network(e.to_string()))?;
        Ok(Arc::new(Self {
            rt,
            http: reqwest::Client::new(),
            base: server_url.trim_end_matches('/').to_string(),
            token,
            listener_task: Mutex::new(None),
            signal_tx: Mutex::new(None),
        }))
    }

    pub fn list_cameras(&self) -> Result<Vec<Camera>, SantaError> {
        let v: Vec<p::Camera> = self.rt.block_on(self.get_json("/api/cameras"))?;
        Ok(v.into_iter().map(Into::into).collect())
    }

    pub fn create_camera(&self, name: String) -> Result<NewCamera, SantaError> {
        let r: p::CreateCameraResponse = self.rt.block_on(async {
            let resp = self
                .http
                .post(format!("{}/api/cameras", self.base))
                .bearer_auth(&self.token)
                .json(&p::CreateCameraRequest { name })
                .send()
                .await?;
            Ok::<_, SantaError>(Self::check(resp).await?.json().await?)
        })?;
        Ok(NewCamera {
            camera: r.camera.into(),
            registration_code: r.registration_code,
        })
    }

    pub fn delete_camera(&self, camera_id: String) -> Result<(), SantaError> {
        let id = parse_uuid(&camera_id)?;
        self.rt.block_on(async {
            let resp = self
                .http
                .delete(format!("{}/api/cameras/{id}", self.base))
                .bearer_auth(&self.token)
                .send()
                .await?;
            Self::check(resp).await.map(|_| ())
        })
    }

    /// Newest first.
    pub fn list_events(&self, limit: u32) -> Result<Vec<SantaEvent>, SantaError> {
        let v: Vec<p::SantaEvent> = self
            .rt
            .block_on(self.get_json(&format!("/api/events?limit={limit}")))?;
        Ok(v.into_iter().map(Into::into).collect())
    }

    /// URL to hand to the video player; it must send [`Self::auth_header`] with the request.
    pub fn clip_url(&self, event_id: String) -> String {
        format!("{}/api/events/{event_id}/clip", self.base)
    }

    pub fn auth_header(&self) -> String {
        format!("Bearer {}", self.token)
    }

    /// Starts (or restarts) the notification/signaling WebSocket, reconnecting automatically.
    pub fn start_listening(&self, listener: Arc<dyn AppListener>) {
        self.stop_listening();
        let (tx, rx) = mpsc::unbounded_channel();
        *self.signal_tx.lock().unwrap() = Some(tx);
        let ws_url = self
            .base
            .replacen("https://", "wss://", 1)
            .replacen("http://", "ws://", 1)
            + "/ws/app";
        let task = self
            .rt
            .spawn(listen_loop(ws_url, self.token.clone(), listener, rx));
        *self.listener_task.lock().unwrap() = Some(task);
    }

    pub fn stop_listening(&self) {
        if let Some(t) = self.listener_task.lock().unwrap().take() {
            t.abort();
        }
        self.signal_tx.lock().unwrap().take();
    }

    pub fn live_offer(
        &self,
        camera_id: String,
        session_id: String,
        sdp: String,
    ) -> Result<(), SantaError> {
        self.signal(p::AppToServer::LiveOffer {
            camera_id: parse_uuid(&camera_id)?,
            session_id: parse_uuid(&session_id)?,
            sdp,
        })
    }

    pub fn live_candidate(
        &self,
        camera_id: String,
        session_id: String,
        candidate: String,
    ) -> Result<(), SantaError> {
        self.signal(p::AppToServer::LiveCandidate {
            camera_id: parse_uuid(&camera_id)?,
            session_id: parse_uuid(&session_id)?,
            candidate,
        })
    }

    pub fn live_stop(&self, camera_id: String, session_id: String) -> Result<(), SantaError> {
        self.signal(p::AppToServer::LiveStop {
            camera_id: parse_uuid(&camera_id)?,
            session_id: parse_uuid(&session_id)?,
        })
    }

    pub fn new_session_id(&self) -> String {
        uuid::Uuid::new_v4().to_string()
    }
}

impl SantaClient {
    fn signal(&self, msg: p::AppToServer) -> Result<(), SantaError> {
        self.signal_tx
            .lock()
            .unwrap()
            .as_ref()
            .ok_or_else(|| SantaError::Network("not connected".into()))?
            .send(msg)
            .map_err(|_| SantaError::Network("not connected".into()))
    }

    async fn check(resp: reqwest::Response) -> Result<reqwest::Response, SantaError> {
        match resp.status() {
            reqwest::StatusCode::UNAUTHORIZED => Err(SantaError::Unauthorized),
            reqwest::StatusCode::NOT_FOUND => Err(SantaError::NotFound),
            s if s.is_client_error() => {
                Err(SantaError::Invalid(resp.text().await.unwrap_or_default()))
            }
            _ => Ok(resp.error_for_status()?),
        }
    }

    async fn get_json<T: serde::de::DeserializeOwned>(&self, path: &str) -> Result<T, SantaError> {
        let resp = self
            .http
            .get(format!("{}{path}", self.base))
            .bearer_auth(&self.token)
            .send()
            .await?;
        Ok(Self::check(resp).await?.json().await?)
    }
}

async fn listen_loop(
    url: String,
    token: String,
    listener: Arc<dyn AppListener>,
    mut outgoing: mpsc::UnboundedReceiver<p::AppToServer>,
) {
    let mut backoff = Duration::from_secs(1);
    loop {
        match connect_once(&url, &token, &listener, &mut outgoing).await {
            Ok(()) => backoff = Duration::from_secs(1),
            Err(e) => tracing::warn!("websocket error: {e}"),
        }
        listener.on_connection(false);
        tokio::time::sleep(backoff).await;
        backoff = (backoff * 2).min(Duration::from_secs(30));
    }
}

async fn connect_once(
    url: &str,
    token: &str,
    listener: &Arc<dyn AppListener>,
    outgoing: &mut mpsc::UnboundedReceiver<p::AppToServer>,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let mut req = url.into_client_request()?;
    req.headers_mut()
        .insert("authorization", format!("Bearer {token}").parse()?);
    let (ws, _) = tokio_tungstenite::connect_async(req).await?;
    listener.on_connection(true);
    let (mut tx, mut rx) = ws.split();
    let mut ping = tokio::time::interval(Duration::from_secs(30));
    loop {
        tokio::select! {
            Some(m) = outgoing.recv() => tx.send(Message::Text(serde_json::to_string(&m)?.into())).await?,
            _ = ping.tick() => tx.send(Message::Ping(Default::default())).await?,
            incoming = rx.next() => match incoming {
                Some(Ok(Message::Text(t))) => match serde_json::from_str::<p::ServerToApp>(&t) {
                    Ok(m) => dispatch(listener, m),
                    Err(e) => tracing::debug!("bad server message: {e}"),
                },
                Some(Ok(Message::Close(_))) | None => return Ok(()),
                Some(Err(e)) => return Err(e.into()),
                Some(Ok(_)) => {}
            },
        }
    }
}

fn dispatch(l: &Arc<dyn AppListener>, m: p::ServerToApp) {
    use p::ServerToApp::*;
    match m {
        Event { event } => l.on_event(event.into()),
        ClipReady { event } => l.on_clip_ready(event.into()),
        CameraStatus { camera_id, online } => l.on_camera_status(camera_id.to_string(), online),
        LiveAnswer {
            camera_id,
            session_id,
            sdp,
        } => l.on_live_answer(camera_id.to_string(), session_id.to_string(), sdp),
        LiveCandidate {
            camera_id,
            session_id,
            candidate,
        } => l.on_live_candidate(camera_id.to_string(), session_id.to_string(), candidate),
        LiveError {
            camera_id,
            session_id,
            message,
        } => l.on_live_error(camera_id.to_string(), session_id.to_string(), message),
    }
}
