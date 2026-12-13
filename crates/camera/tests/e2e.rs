//! End to end: real cloud router + real camera binary, with a fake `ffmpeg` that loops a Santa-coloured JPEG.
#![cfg(unix)]

use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use futures_util::StreamExt;
use image::{Rgb, RgbImage};
use santa_cloud::{
    blob::LocalBlobStore,
    routes::router,
    state::{AppState, Hub},
    store::MemoryStore,
};
use santa_proto::*;
use tokio_tungstenite::tungstenite::Message;

const FAKE_FFMPEG: &str = r#"#!/bin/sh
for a; do last="$a"; done
case "$*" in
  *"-i -"*) cat >/dev/null; printf fakemp4 > "$last" ;;
  *) while true; do cat "$FAKE_JPEG" || exit 1; sleep 0.1; done ;;
esac
"#;

#[tokio::test(flavor = "multi_thread")]
async fn detection_uploads_event_and_clip() {
    let dir = std::env::temp_dir().join(format!("santa-e2e-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();

    let jpeg = dir.join("santa.jpg");
    RgbImage::from_fn(160, 120, |x, _| {
        if x < 60 {
            Rgb([200, 20, 20])
        } else if x < 90 {
            Rgb([250, 250, 250])
        } else {
            Rgb([30, 80, 30])
        }
    })
    .save(&jpeg)
    .unwrap();
    let ffmpeg = dir.join("ffmpeg");
    std::fs::write(&ffmpeg, FAKE_FFMPEG).unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&ffmpeg, std::fs::Permissions::from_mode(0o755)).unwrap();

    let state = AppState {
        store: Arc::new(MemoryStore::default()),
        blobs: Arc::new(LocalBlobStore::new(dir.join("clips"))),
        hub: Arc::new(Hub::default()),
        app_token: Arc::new("app".into()),
    };
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let server = format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port());
    tokio::spawn(async move { axum::serve(listener, router(state)).await.unwrap() });

    let http = reqwest::Client::new();
    let created: CreateCameraResponse = http
        .post(format!("{server}/api/cameras"))
        .bearer_auth("app")
        .json(&CreateCameraRequest {
            name: "test".into(),
        })
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();

    let bin = env!("CARGO_BIN_EXE_santa-camera");
    let cfg = dir.join("config.json");
    let status = std::process::Command::new(bin)
        .args([
            "--config",
            cfg.to_str().unwrap(),
            "register",
            "--server",
            &server,
            "--code",
            &created.registration_code,
        ])
        .status()
        .unwrap();
    assert!(status.success());

    let ws_url = server.replacen("http", "ws", 1) + "/ws/app?token=app";
    let (mut app, _) = tokio_tungstenite::connect_async(ws_url).await.unwrap();

    let mut camera = tokio::process::Command::new(bin)
        .args([
            "--config",
            cfg.to_str().unwrap(),
            "run",
            "--source",
            "file:unused.mp4",
            "--pre-roll-secs",
            "1",
            "--post-roll-secs",
            "1",
        ])
        .env("FFMPEG", &ffmpeg)
        .env("FAKE_JPEG", &jpeg)
        .stdout(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .unwrap();

    let (mut event, mut clip_ready) = (None, false);
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    while !clip_ready {
        let msg = tokio::time::timeout_at(deadline, app.next())
            .await
            .expect("timed out waiting for Santa")
            .unwrap()
            .unwrap();
        let Message::Text(t) = msg else { continue };
        match serde_json::from_str::<ServerToApp>(&t).unwrap() {
            ServerToApp::Event { event: e } => event = Some(e),
            ServerToApp::ClipReady { event: e } => {
                assert_eq!(Some(e.id), event.as_ref().map(|e| e.id));
                clip_ready = true;
            }
            _ => {}
        }
    }
    let event = event.unwrap();
    assert!(event.confidence > 0.8);
    let clip = http
        .get(format!("{server}/api/events/{}/clip", event.id))
        .bearer_auth("app")
        .send()
        .await
        .unwrap()
        .bytes()
        .await
        .unwrap();
    assert_eq!(&clip[..], b"fakemp4");

    camera.kill().await.unwrap();
    std::fs::remove_dir_all(dir).ok();
}
