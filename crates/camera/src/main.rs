mod api;
mod config;
mod control;
mod live;
mod recorder;
mod source;
mod web;

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::Result;
use clap::{Parser, Subcommand};
use santa_detector::{ColorDetector, Debouncer, Detector, OnnxDetector};
use tokio::sync::{broadcast, mpsc};

use crate::{recorder::Detection, source::Source};

#[derive(Parser)]
#[command(about = "Santa camera: watches a video feed and reports Santa sightings to the cloud")]
struct Cli {
    /// Config file with the camera credentials.
    #[arg(long, global = true)]
    config: Option<PathBuf>,
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Register this camera using the code shown in the app.
    Register {
        #[arg(long, env = "SANTA_SERVER")]
        server: String,
        #[arg(long)]
        code: String,
    },
    /// Watch the video feed.
    Run {
        /// `webcam`, `webcam:<device>` or a video file path (looped).
        #[arg(long, default_value = "webcam")]
        source: Source,
        /// ONNX classifier (see tools/train); the built-in red/white color heuristic is used if omitted.
        #[arg(long)]
        model: Option<PathBuf>,
        /// Square input size the model expects.
        #[arg(long, default_value_t = 28)]
        model_size: u32,
        #[arg(long, default_value_t = 0.8)]
        threshold: f32,
        /// Consecutive positive detections needed to report Santa.
        #[arg(long, default_value_t = 3)]
        confirm: u32,
        /// Minimum seconds between two reported sightings.
        #[arg(long, default_value_t = 60)]
        cooldown_secs: u64,
        #[arg(long, default_value_t = 10)]
        fps: u32,
        /// Frames analysed per second.
        #[arg(long, default_value_t = 2)]
        detect_fps: u32,
        #[arg(long, default_value_t = 640)]
        width: u32,
        #[arg(long, default_value_t = 5)]
        pre_roll_secs: u64,
        #[arg(long, default_value_t = 5)]
        post_roll_secs: u64,
        /// Enable the local browser viewer on this loopback port (0 selects a free port).
        #[arg(long, env = "WEB_PORT")]
        web_port: Option<u16>,
    },
}

#[tokio::main]
async fn main() -> Result<()> {
    #[allow(deprecated)]
    rustls::crypto::ring::default_provider()
        .install_default()
        .ok();
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .init();
    let cli = Cli::parse();
    let cfg_path = cli.config.unwrap_or_else(config::default_path);

    match cli.cmd {
        Cmd::Register { server, code } => {
            let cfg = api::register(&server, &code).await?;
            cfg.save(&cfg_path)?;
            println!(
                "Registered camera {}; credentials saved to {}",
                cfg.camera_id,
                cfg_path.display()
            );
            Ok(())
        }
        Cmd::Run {
            source,
            model,
            model_size,
            threshold,
            confirm,
            cooldown_secs,
            fps,
            detect_fps,
            width,
            pre_roll_secs,
            post_roll_secs,
            web_port,
        } => {
            let cfg = config::Config::load(&cfg_path)?;
            let api = Arc::new(api::ApiClient::new(&cfg));
            let detector: Box<dyn Detector> = match model {
                Some(p) => Box::new(OnnxDetector::load(p, model_size)?),
                None => Box::new(ColorDetector),
            };

            let (frames_tx, _) = broadcast::channel(64);
            let (det_tx, det_rx) = mpsc::channel(8);

            let web_server = if let Some(port) = web_port {
                let listener = tokio::net::TcpListener::bind(("127.0.0.1", port)).await?;
                let address = listener.local_addr()?;
                tracing::info!("local live viewer: http://{address}/");
                Some((listener, address))
            } else {
                None
            };

            tokio::spawn(recorder::run(
                frames_tx.subscribe(),
                det_rx,
                recorder::RecorderConfig {
                    fps,
                    pre_roll: Duration::from_secs(pre_roll_secs),
                    post_roll: Duration::from_secs(post_roll_secs),
                },
                api,
            ));
            tokio::spawn(detect_loop(
                frames_tx.subscribe(),
                detector,
                Debouncer::new(threshold, confirm, Duration::from_secs(cooldown_secs)),
                (fps / detect_fps.max(1)).max(1) as usize,
                det_tx,
            ));
            tokio::spawn(control::run(cfg, frames_tx.clone(), fps));

            tokio::select! {
                result = async {
                    match web_server {
                        Some((listener, _)) => web::serve(listener, frames_tx.clone(), fps).await,
                        None => std::future::pending().await,
                    }
                } => result,
                r = source::run(source, fps, width, frames_tx.clone()) => r,
                _ = tokio::signal::ctrl_c() => Ok(()),
            }
        }
    }
}

async fn detect_loop(
    mut frames: broadcast::Receiver<source::Frame>,
    detector: Box<dyn Detector>,
    mut debouncer: Debouncer,
    every: usize,
    out: mpsc::Sender<Detection>,
) {
    let detector = Arc::new(std::sync::Mutex::new(detector));
    let mut n = 0usize;
    loop {
        let frame = match frames.recv().await {
            Ok(f) => f,
            Err(broadcast::error::RecvError::Lagged(_)) => continue,
            Err(_) => return,
        };
        n += 1;
        if !n.is_multiple_of(every) {
            continue;
        }
        let detector = detector.clone();
        let score = tokio::task::spawn_blocking(move || -> Result<f32> {
            let img =
                image::load_from_memory_with_format(&frame, image::ImageFormat::Jpeg)?.to_rgb8();
            detector.lock().unwrap().score(&img)
        })
        .await;
        match score {
            Ok(Ok(score)) => {
                tracing::debug!("score {score:.2}");
                if let Some(confidence) = debouncer.update(score, Instant::now()) {
                    let _ = out
                        .send(Detection {
                            at: chrono::Utc::now(),
                            confidence,
                        })
                        .await;
                }
            }
            Ok(Err(e)) => tracing::warn!("detection failed: {e:#}"),
            Err(e) => tracing::warn!("detection task failed: {e}"),
        }
    }
}
