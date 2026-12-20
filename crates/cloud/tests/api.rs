use std::sync::Arc;

use futures_util::{SinkExt, StreamExt};
use santa_cloud::{
    blob::{BlobStore, LocalBlobStore},
    routes::router,
    state::{AppState, Hub},
    store::MemoryStore,
};
use santa_proto::*;
use tokio_tungstenite::tungstenite::{client::IntoClientRequest, Message};
use uuid::Uuid;

const APP_TOKEN: &str = "app-secret";

type Ws =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

struct TempDir(std::path::PathBuf);

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

async fn spawn() -> (String, reqwest::Client, TempDir) {
    let dir = TempDir(std::env::temp_dir().join(format!("santa-test-{}", Uuid::new_v4())));
    let blobs = Arc::new(LocalBlobStore::new(&dir.0));
    let (host, http) = spawn_with_blobs(blobs).await;
    (host, http, dir)
}

async fn spawn_with_blobs(blobs: Arc<dyn BlobStore>) -> (String, reqwest::Client) {
    let state = AppState {
        store: Arc::new(MemoryStore::default()),
        blobs,
        hub: Arc::new(Hub::default()),
        app_token: Arc::new(APP_TOKEN.into()),
    };
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, router(state)).await.unwrap() });
    (format!("127.0.0.1:{}", addr.port()), reqwest::Client::new())
}

async fn ws_connect(url: String, bearer: Option<&str>) -> Ws {
    let mut req = url.into_client_request().unwrap();
    if let Some(t) = bearer {
        req.headers_mut()
            .insert("authorization", format!("Bearer {t}").parse().unwrap());
    }
    tokio_tungstenite::connect_async(req).await.unwrap().0
}

async fn recv_json<T: serde::de::DeserializeOwned>(ws: &mut Ws) -> T {
    loop {
        match tokio::time::timeout(std::time::Duration::from_secs(5), ws.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap()
        {
            Message::Text(t) => return serde_json::from_str(&t).unwrap(),
            _ => continue,
        }
    }
}

fn text<T: serde::Serialize>(m: &T) -> Message {
    Message::Text(serde_json::to_string(m).unwrap().into())
}

async fn register(host: &str, http: &reqwest::Client) -> (Camera, String) {
    let created: CreateCameraResponse = http
        .post(format!("http://{host}/api/cameras"))
        .bearer_auth(APP_TOKEN)
        .json(&CreateCameraRequest {
            name: "Living room".into(),
        })
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let reg: RegisterCameraResponse = http
        .post(format!("http://{host}/api/cameras/register"))
        .json(&RegisterCameraRequest {
            registration_code: created.registration_code.to_lowercase(),
        })
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(reg.camera_id, created.camera.id);
    (created.camera, reg.token)
}

async fn post_event(host: &str, http: &reqwest::Client, token: &str) -> CreateEventResponse {
    http.post(format!("http://{host}/api/camera/events"))
        .bearer_auth(token)
        .json(&CreateEventRequest {
            detected_at: chrono::Utc::now(),
            confidence: 0.97,
        })
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap()
}

#[tokio::test]
async fn auth_is_required() {
    let (host, http, _d) = spawn().await;
    let r = http
        .get(format!("http://{host}/api/cameras"))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 401);
    let r = http
        .get(format!("http://{host}/api/cameras"))
        .bearer_auth("nope")
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 401);
    // The app token must not work as a camera token.
    let r = http
        .post(format!("http://{host}/api/camera/events"))
        .bearer_auth(APP_TOKEN)
        .json(&CreateEventRequest {
            detected_at: chrono::Utc::now(),
            confidence: 0.9,
        })
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 401);
}

#[tokio::test]
async fn registration_code_is_single_use() {
    let (host, http, _d) = spawn().await;
    let created: CreateCameraResponse = http
        .post(format!("http://{host}/api/cameras"))
        .bearer_auth(APP_TOKEN)
        .json(&CreateCameraRequest { name: "c".into() })
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let body = RegisterCameraRequest {
        registration_code: created.registration_code,
    };
    let url = format!("http://{host}/api/cameras/register");
    assert_eq!(
        http.post(&url).json(&body).send().await.unwrap().status(),
        200
    );
    assert_eq!(
        http.post(&url).json(&body).send().await.unwrap().status(),
        404
    );
}

mod event_deletion_tests {
    use super::*;
    #[tokio::test]
    async fn app_can_delete_event_and_clip() {
        let (host, http, dir) = spawn().await;
        let (_, token) = register(&host, &http).await;
        let event = post_event(&host, &http, &token).await;
        let url = format!("http://{host}/api/events/{}", event.id);
        let clip_url = format!("{url}/clip");
        let other = post_event(&host, &http, &token).await;
        assert_eq!(
            http.put(format!("http://{host}/api/camera/events/{}/clip", event.id))
                .bearer_auth(&token)
                .body(vec![1, 2, 3])
                .send()
                .await
                .unwrap()
                .status(),
            204
        );
        assert_eq!(http.delete(&url).send().await.unwrap().status(), 401);
        assert_eq!(
            http.delete(&url)
                .bearer_auth(&token)
                .send()
                .await
                .unwrap()
                .status(),
            401
        );
        assert_eq!(
            http.delete(&clip_url)
                .bearer_auth(APP_TOKEN)
                .send()
                .await
                .unwrap()
                .status(),
            405
        );
        assert!(dir.0.join(format!("{}.mp4", event.id)).exists());
        assert_eq!(
            http.delete(&url)
                .bearer_auth(APP_TOKEN)
                .send()
                .await
                .unwrap()
                .status(),
            204
        );
        assert!(!dir.0.join(format!("{}.mp4", event.id)).exists());
        assert_eq!(
            http.get(&clip_url)
                .bearer_auth(APP_TOKEN)
                .send()
                .await
                .unwrap()
                .status(),
            404
        );
        let events: Vec<SantaEvent> = http
            .get(format!("http://{host}/api/events"))
            .bearer_auth(APP_TOKEN)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].id, other.id);
        assert_eq!(
            http.delete(&url)
                .bearer_auth(APP_TOKEN)
                .send()
                .await
                .unwrap()
                .status(),
            404
        );
        assert_eq!(
            http.put(format!("http://{host}/api/camera/events/{}/clip", event.id))
                .bearer_auth(&token)
                .body(vec![1])
                .send()
                .await
                .unwrap()
                .status(),
            404
        );
        assert_eq!(
            http.delete(format!("http://{host}/api/events/{}", other.id))
                .bearer_auth(APP_TOKEN)
                .send()
                .await
                .unwrap()
                .status(),
            204
        );
        let events: Vec<SantaEvent> = http
            .get(format!("http://{host}/api/events"))
            .bearer_auth(APP_TOKEN)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert!(events.is_empty());
        let missing = format!("http://{host}/api/events/{}", Uuid::new_v4());
        assert_eq!(
            http.delete(missing)
                .bearer_auth(APP_TOKEN)
                .send()
                .await
                .unwrap()
                .status(),
            404
        );
    }

    struct DeleteFails;

    #[async_trait::async_trait]
    impl BlobStore for DeleteFails {
        async fn put(&self, _: &str, _: Vec<u8>) -> anyhow::Result<()> {
            Ok(())
        }

        async fn get(&self, _: &str) -> anyhow::Result<Option<Vec<u8>>> {
            Ok(Some(vec![1]))
        }

        async fn delete(&self, _: &str) -> anyhow::Result<()> {
            anyhow::bail!("storage unavailable")
        }
    }

    #[tokio::test]
    async fn failed_clip_deletion_keeps_event() {
        let (host, http) = spawn_with_blobs(Arc::new(DeleteFails)).await;
        let (_, token) = register(&host, &http).await;
        let event = post_event(&host, &http, &token).await;
        assert_eq!(
            http.put(format!("http://{host}/api/camera/events/{}/clip", event.id))
                .bearer_auth(token)
                .body(vec![1])
                .send()
                .await
                .unwrap()
                .status(),
            204
        );
        assert_eq!(
            http.delete(format!("http://{host}/api/events/{}", event.id))
                .bearer_auth(APP_TOKEN)
                .send()
                .await
                .unwrap()
                .status(),
            500
        );
        let events: Vec<SantaEvent> = http
            .get(format!("http://{host}/api/events"))
            .bearer_auth(APP_TOKEN)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert!(events[0].has_clip);
    }
}

#[tokio::test]
async fn event_and_clip_flow_notifies_app() {
    let (host, http, _d) = spawn().await;
    let (cam, token) = register(&host, &http).await;
    let mut app = ws_connect(format!("ws://{host}/ws/app?token={APP_TOKEN}"), None).await;
    let ev = post_event(&host, &http, &token).await;
    match recv_json::<ServerToApp>(&mut app).await {
        ServerToApp::Event { event } => {
            assert_eq!(event.id, ev.id);
            assert_eq!(event.camera_id, cam.id);
            assert!(!event.has_clip);
        }
        other => panic!("unexpected {other:?}"),
    }

    let clip = vec![1u8, 2, 3, 4];
    let r = http
        .put(format!("http://{host}/api/camera/events/{}/clip", ev.id))
        .bearer_auth(&token)
        .body(clip.clone())
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 204);
    assert!(
        matches!(recv_json::<ServerToApp>(&mut app).await, ServerToApp::ClipReady { event } if event.has_clip)
    );

    let events: Vec<SantaEvent> = http
        .get(format!("http://{host}/api/events"))
        .bearer_auth(APP_TOKEN)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(events.len(), 1);
    assert!(events[0].has_clip);
    let got = http
        .get(format!("http://{host}/api/events/{}/clip", ev.id))
        .bearer_auth(APP_TOKEN)
        .send()
        .await
        .unwrap();
    assert_eq!(got.headers()["content-type"], "video/mp4");
    assert_eq!(got.bytes().await.unwrap().to_vec(), clip);
}

#[tokio::test]
async fn cannot_upload_clip_for_other_cameras_event() {
    let (host, http, _d) = spawn().await;
    let (_c1, t1) = register(&host, &http).await;
    let (_c2, t2) = register(&host, &http).await;
    let ev = post_event(&host, &http, &t1).await;
    let r = http
        .put(format!("http://{host}/api/camera/events/{}/clip", ev.id))
        .bearer_auth(&t2)
        .body(vec![1])
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 404);
}

#[tokio::test]
async fn live_signaling_is_relayed_and_online_status_tracked() {
    let (host, http, _d) = spawn().await;
    let (cam, token) = register(&host, &http).await;
    let mut app = ws_connect(format!("ws://{host}/ws/app"), Some(APP_TOKEN)).await;
    let session_id = Uuid::new_v4();

    // Offline camera: the app gets an error back.
    app.send(text(&AppToServer::LiveOffer {
        camera_id: cam.id,
        session_id,
        sdp: "x".into(),
    }))
    .await
    .unwrap();
    assert!(matches!(
        recv_json::<ServerToApp>(&mut app).await,
        ServerToApp::LiveError { .. }
    ));

    let mut camws = ws_connect(format!("ws://{host}/ws/camera"), Some(&token)).await;
    assert!(matches!(
        recv_json::<ServerToApp>(&mut app).await,
        ServerToApp::CameraStatus { online: true, .. }
    ));
    let cams: Vec<Camera> = http
        .get(format!("http://{host}/api/cameras"))
        .bearer_auth(APP_TOKEN)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(cams[0].online && cams[0].registered);

    app.send(text(&AppToServer::LiveOffer {
        camera_id: cam.id,
        session_id,
        sdp: "offer".into(),
    }))
    .await
    .unwrap();
    assert_eq!(
        recv_json::<ServerToCamera>(&mut camws).await,
        ServerToCamera::LiveOffer {
            session_id,
            sdp: "offer".into()
        }
    );

    camws
        .send(text(&CameraToServer::LiveAnswer {
            session_id,
            sdp: "answer".into(),
        }))
        .await
        .unwrap();
    assert_eq!(
        recv_json::<ServerToApp>(&mut app).await,
        ServerToApp::LiveAnswer {
            camera_id: cam.id,
            session_id,
            sdp: "answer".into()
        }
    );

    camws.close(None).await.unwrap();
    assert!(matches!(
        recv_json::<ServerToApp>(&mut app).await,
        ServerToApp::CameraStatus { online: false, .. }
    ));
}
