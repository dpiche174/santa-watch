use std::sync::{Arc, Mutex};
use std::time::Duration;

use santa_app_core::{AppListener, SantaClient, SantaEvent};
use santa_cloud::{
    blob::LocalBlobStore,
    routes::router,
    state::{AppState, Hub},
    store::MemoryStore,
};
use santa_proto::*;

#[derive(Default)]
struct Recorder {
    log: Mutex<Vec<String>>,
}

impl AppListener for Recorder {
    fn on_connection(&self, connected: bool) {
        self.log.lock().unwrap().push(format!("conn:{connected}"));
    }
    fn on_event(&self, e: SantaEvent) {
        self.log.lock().unwrap().push(format!("event:{}", e.id));
    }
    fn on_clip_ready(&self, e: SantaEvent) {
        self.log.lock().unwrap().push(format!("clip:{}", e.id));
    }
    fn on_camera_status(&self, _: String, online: bool) {
        self.log.lock().unwrap().push(format!("status:{online}"));
    }
    fn on_live_answer(&self, _: String, _: String, _: String) {}
    fn on_live_candidate(&self, _: String, _: String, _: String) {}
    fn on_live_error(&self, _: String, _: String, _: String) {}
}

#[tokio::test(flavor = "multi_thread")]
async fn client_manages_cameras_and_receives_events() {
    let dir = std::env::temp_dir().join(format!("santa-core-{}", uuid::Uuid::new_v4()));
    let state = AppState {
        store: Arc::new(MemoryStore::default()),
        blobs: Arc::new(LocalBlobStore::new(&dir)),
        hub: Arc::new(Hub::default()),
        app_token: Arc::new("tok".into()),
    };
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port());
    tokio::spawn(async move { axum::serve(listener, router(state)).await.unwrap() });

    let u = url.clone();
    let (client, rec, code) = tokio::task::spawn_blocking(move || {
        let bad = SantaClient::new(u.clone(), "wrong".into()).unwrap();
        assert!(matches!(
            bad.list_cameras(),
            Err(santa_app_core::SantaError::Unauthorized)
        ));
        drop(bad);

        let client = SantaClient::new(u, "tok".into()).unwrap();
        let rec = Arc::new(Recorder::default());
        client.start_listening(rec.clone());
        std::thread::sleep(Duration::from_millis(500));
        let created = client.create_camera("Porch".into()).unwrap();
        assert_eq!(client.list_cameras().unwrap().len(), 1);
        (client, rec, created.registration_code)
    })
    .await
    .unwrap();

    // Camera side.
    let http = reqwest::Client::new();
    let reg: RegisterCameraResponse = http
        .post(format!("{url}/api/cameras/register"))
        .json(&RegisterCameraRequest {
            registration_code: code,
        })
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    http.post(format!("{url}/api/camera/events"))
        .bearer_auth(&reg.token)
        .json(&CreateEventRequest {
            detected_at: chrono_now(),
            confidence: 0.9,
        })
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();

    tokio::task::spawn_blocking(move || {
        for _ in 0..50 {
            if rec
                .log
                .lock()
                .unwrap()
                .iter()
                .any(|l| l.starts_with("event:"))
            {
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        let log = rec.log.lock().unwrap().clone();
        assert!(log.contains(&"conn:true".to_string()), "{log:?}");
        assert!(log.iter().any(|l| l.starts_with("event:")), "{log:?}");
        let events = client.list_events(10).unwrap();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].camera_name, "Porch");
        assert!(client.clip_url(events[0].id.clone()).ends_with("/clip"));
        client.delete_camera(reg.camera_id.to_string()).unwrap();
        assert!(client.list_cameras().unwrap().is_empty());
    })
    .await
    .unwrap();
}

fn chrono_now() -> chrono::DateTime<chrono::Utc> {
    chrono::Utc::now()
}
