use axum::{
    body::Bytes,
    extract::{
        ws::{Message, WebSocket, WebSocketUpgrade},
        DefaultBodyLimit, FromRequestParts, Path, Query, State,
    },
    http::{header, request::Parts, HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, post, put},
    Json, Router,
};
use chrono::{DateTime, Utc};
use futures_util::{SinkExt, StreamExt};
use santa_proto::*;
use serde::Deserialize;
use tokio::sync::{broadcast, mpsc};
use uuid::Uuid;

use crate::{
    error::{ApiError, ApiResult},
    state::AppState,
    store::{hash_token, random_token},
};

const MAX_CLIP_BYTES: usize = 100 * 1024 * 1024;

pub fn router(state: AppState) -> Router {
    Router::new()
        .route("/healthz", get(|| async { "ok" }))
        .route("/api/cameras", post(create_camera).get(list_cameras))
        .route("/api/cameras/register", post(register_camera))
        .route("/api/cameras/{id}", axum::routing::delete(delete_camera))
        .route("/api/camera/events", post(create_event))
        .route("/api/camera/events/{id}/clip", put(upload_clip))
        .route("/api/events", get(list_events))
        .route("/api/events/{id}", axum::routing::delete(delete_event))
        .route("/api/events/{id}/clip", get(get_clip))
        .route("/ws/app", get(ws_app))
        .route("/ws/camera", get(ws_camera))
        .layer(DefaultBodyLimit::max(MAX_CLIP_BYTES))
        .layer(tower_http::trace::TraceLayer::new_for_http())
        .with_state(state)
}

fn bearer(headers: &HeaderMap) -> Option<&str> {
    headers
        .get(header::AUTHORIZATION)?
        .to_str()
        .ok()?
        .strip_prefix("Bearer ")
}

fn query_token(parts: &Parts) -> Option<String> {
    parts
        .uri
        .query()?
        .split('&')
        .find_map(|kv| kv.strip_prefix("token="))
        .map(str::to_string)
}

fn constant_time_eq(a: &str, b: &str) -> bool {
    a.len() == b.len()
        && a.bytes()
            .zip(b.bytes())
            .fold(0u8, |acc, (x, y)| acc | (x ^ y))
            == 0
}

/// Authenticated mobile app (bearer token, or `?token=` for WebSocket clients).
pub struct AppAuth;

impl FromRequestParts<AppState> for AppAuth {
    type Rejection = ApiError;
    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, ApiError> {
        let token = bearer(&parts.headers)
            .map(str::to_string)
            .or_else(|| query_token(parts));
        match token {
            Some(t) if constant_time_eq(&t, &state.app_token) => Ok(AppAuth),
            _ => Err(ApiError::Unauthorized),
        }
    }
}

/// Authenticated camera, resolved from its registration token.
pub struct CameraAuth(pub Camera);

impl FromRequestParts<AppState> for CameraAuth {
    type Rejection = ApiError;
    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, ApiError> {
        let token = bearer(&parts.headers).ok_or(ApiError::Unauthorized)?;
        let cam = state
            .store
            .camera_by_token_hash(&hash_token(token))
            .await?
            .ok_or(ApiError::Unauthorized)?;
        Ok(CameraAuth(cam))
    }
}

fn with_online(state: &AppState, mut c: Camera) -> Camera {
    c.online = state.hub.is_online(c.id);
    c
}

async fn create_camera(
    State(s): State<AppState>,
    _: AppAuth,
    Json(req): Json<CreateCameraRequest>,
) -> ApiResult<Json<CreateCameraResponse>> {
    let name = req.name.trim();
    if name.is_empty() || name.len() > 100 {
        return Err(ApiError::BadRequest("name must be 1-100 characters".into()));
    }
    let (camera, registration_code) = s.store.create_camera(name).await?;
    Ok(Json(CreateCameraResponse {
        camera,
        registration_code,
    }))
}

async fn list_cameras(State(s): State<AppState>, _: AppAuth) -> ApiResult<Json<Vec<Camera>>> {
    let cams = s.store.list_cameras().await?;
    Ok(Json(cams.into_iter().map(|c| with_online(&s, c)).collect()))
}

async fn delete_camera(
    State(s): State<AppState>,
    _: AppAuth,
    Path(id): Path<Uuid>,
) -> ApiResult<StatusCode> {
    if s.store.delete_camera(id).await? {
        s.hub.disconnect_camera(id);
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(ApiError::NotFound)
    }
}

async fn register_camera(
    State(s): State<AppState>,
    Json(req): Json<RegisterCameraRequest>,
) -> ApiResult<Json<RegisterCameraResponse>> {
    let token = random_token();
    let code = req.registration_code.trim().to_uppercase();
    let camera_id = s
        .store
        .register_camera(&code, &hash_token(&token))
        .await?
        .ok_or(ApiError::NotFound)?;
    Ok(Json(RegisterCameraResponse { camera_id, token }))
}

async fn create_event(
    State(s): State<AppState>,
    CameraAuth(cam): CameraAuth,
    Json(req): Json<CreateEventRequest>,
) -> ApiResult<Json<CreateEventResponse>> {
    let event = s
        .store
        .create_event(&cam, req.detected_at, req.confidence)
        .await?;
    s.hub.notify_apps(ServerToApp::Event {
        event: event.clone(),
    });
    Ok(Json(CreateEventResponse { id: event.id }))
}

fn clip_key(id: Uuid) -> String {
    format!("{id}.mp4")
}

async fn upload_clip(
    State(s): State<AppState>,
    CameraAuth(cam): CameraAuth,
    Path(id): Path<Uuid>,
    body: Bytes,
) -> ApiResult<StatusCode> {
    let _guard = s.hub.clip_write.lock().await;
    let event = s
        .store
        .get_event(id)
        .await?
        .filter(|e| e.camera_id == cam.id)
        .ok_or(ApiError::NotFound)?;
    if body.is_empty() {
        return Err(ApiError::BadRequest("empty clip".into()));
    }
    s.blobs.put(&clip_key(event.id), body.to_vec()).await?;
    let event = s
        .store
        .set_clip(id, true)
        .await?
        .ok_or(ApiError::NotFound)?;
    s.hub.notify_apps(ServerToApp::ClipReady { event });
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
struct ListEventsQuery {
    since: Option<DateTime<Utc>>,
    limit: Option<i64>,
}

async fn list_events(
    State(s): State<AppState>,
    _: AppAuth,
    Query(q): Query<ListEventsQuery>,
) -> ApiResult<Json<Vec<SantaEvent>>> {
    Ok(Json(
        s.store
            .list_events(q.since, q.limit.unwrap_or(50).clamp(1, 200))
            .await?,
    ))
}

async fn get_clip(
    State(s): State<AppState>,
    _: AppAuth,
    Path(id): Path<Uuid>,
) -> ApiResult<Response> {
    let data = s
        .blobs
        .get(&clip_key(id))
        .await?
        .ok_or(ApiError::NotFound)?;
    Ok(([(header::CONTENT_TYPE, "video/mp4")], data).into_response())
}

async fn delete_event(
    State(s): State<AppState>,
    _: AppAuth,
    Path(id): Path<Uuid>,
) -> ApiResult<StatusCode> {
    let _guard = s.hub.clip_write.lock().await;
    s.store.get_event(id).await?.ok_or(ApiError::NotFound)?;
    s.blobs.delete(&clip_key(id)).await?;
    if s.store.delete_event(id).await? {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(ApiError::NotFound)
    }
}

async fn ws_app(State(s): State<AppState>, _: AppAuth, ws: WebSocketUpgrade) -> Response {
    ws.on_upgrade(move |socket| handle_app_socket(s, socket))
}

async fn handle_app_socket(s: AppState, socket: WebSocket) {
    let (mut tx, mut rx) = socket.split();
    let mut events = s.hub.subscribe();
    loop {
        tokio::select! {
            msg = events.recv() => match msg {
                Ok(m) => {
                    let Ok(text) = serde_json::to_string(&m) else { continue };
                    if tx.send(Message::Text(text.into())).await.is_err() { break }
                }
                Err(broadcast::error::RecvError::Lagged(_)) => continue,
                Err(_) => break,
            },
            incoming = rx.next() => match incoming {
                Some(Ok(Message::Text(t))) => match serde_json::from_str::<AppToServer>(&t) {
                    Ok(m) => route_app_message(&s, m),
                    Err(e) => tracing::debug!("bad app message: {e}"),
                },
                Some(Ok(Message::Close(_))) | None | Some(Err(_)) => break,
                Some(Ok(_)) => {}
            },
        }
    }
}

fn route_app_message(s: &AppState, msg: AppToServer) {
    match msg {
        AppToServer::LiveOffer {
            camera_id,
            session_id,
            sdp,
        } => {
            if !s
                .hub
                .send_to_camera(camera_id, ServerToCamera::LiveOffer { session_id, sdp })
            {
                s.hub.notify_apps(ServerToApp::LiveError {
                    camera_id,
                    session_id,
                    message: "camera offline".into(),
                });
            }
        }
        AppToServer::LiveCandidate {
            camera_id,
            session_id,
            candidate,
        } => {
            s.hub.send_to_camera(
                camera_id,
                ServerToCamera::LiveCandidate {
                    session_id,
                    candidate,
                },
            );
        }
        AppToServer::LiveStop {
            camera_id,
            session_id,
        } => {
            s.hub
                .send_to_camera(camera_id, ServerToCamera::LiveStop { session_id });
        }
    }
}

async fn ws_camera(
    State(s): State<AppState>,
    CameraAuth(cam): CameraAuth,
    ws: WebSocketUpgrade,
) -> Response {
    ws.on_upgrade(move |socket| handle_camera_socket(s, cam, socket))
}

async fn handle_camera_socket(s: AppState, cam: Camera, socket: WebSocket) {
    let (mut tx, mut rx) = socket.split();
    let (out_tx, mut out_rx) = mpsc::unbounded_channel();
    let conn = s.hub.camera_connected(cam.id, out_tx);
    loop {
        tokio::select! {
            out = out_rx.recv() => match out {
                Some(m) => {
                    let Ok(text) = serde_json::to_string(&m) else { continue };
                    if tx.send(Message::Text(text.into())).await.is_err() { break }
                }
                // Replaced by a newer connection or camera deleted.
                None => break,
            },
            incoming = rx.next() => match incoming {
                Some(Ok(Message::Text(t))) => match serde_json::from_str::<CameraToServer>(&t) {
                    Ok(m) => s.hub.notify_apps(match m {
                        CameraToServer::LiveAnswer { session_id, sdp } => ServerToApp::LiveAnswer { camera_id: cam.id, session_id, sdp },
                        CameraToServer::LiveCandidate { session_id, candidate } => ServerToApp::LiveCandidate { camera_id: cam.id, session_id, candidate },
                        CameraToServer::LiveError { session_id, message } => ServerToApp::LiveError { camera_id: cam.id, session_id, message },
                    }),
                    Err(e) => tracing::debug!("bad camera message: {e}"),
                },
                Some(Ok(Message::Ping(p))) => { let _ = tx.send(Message::Pong(p)).await; }
                Some(Ok(Message::Close(_))) | None | Some(Err(_)) => break,
                Some(Ok(_)) => {}
            },
        }
    }
    s.hub.camera_disconnected(cam.id, conn);
}
