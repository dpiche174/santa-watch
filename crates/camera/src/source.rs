use std::path::PathBuf;
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{bail, Context, Result};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::Command;
use tokio::sync::broadcast;

/// One JPEG-encoded video frame.
pub type Frame = Arc<Vec<u8>>;

pub fn ffmpeg_bin() -> String {
    std::env::var("FFMPEG").unwrap_or_else(|_| "ffmpeg".into())
}

#[derive(Debug, Clone, PartialEq)]
pub enum Source {
    /// Webcam device (e.g. `/dev/video0`, or a device name/index on macOS/Windows).
    Webcam(String),
    /// Pre-recorded file, looped forever at real-time speed.
    File(PathBuf),
}

impl std::str::FromStr for Source {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, String> {
        if s == "webcam" {
            let dev = if cfg!(target_os = "linux") {
                "/dev/video0"
            } else if cfg!(target_os = "macos") {
                "0"
            } else {
                "video=Integrated Camera"
            };
            Ok(Source::Webcam(dev.into()))
        } else if let Some(dev) = s.strip_prefix("webcam:") {
            Ok(Source::Webcam(dev.into()))
        } else {
            Ok(Source::File(PathBuf::from(
                s.strip_prefix("file:").unwrap_or(s),
            )))
        }
    }
}

impl Source {
    fn input_args(&self) -> Vec<String> {
        let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        match self {
            Source::Webcam(dev) => {
                let mut a = if cfg!(target_os = "linux") {
                    s(&[
                        "-f",
                        "v4l2",
                        "-input_format",
                        "mjpeg",
                        "-video_size",
                        "640x480",
                    ])
                } else if cfg!(target_os = "macos") {
                    s(&["-f", "avfoundation", "-framerate", "30"])
                } else {
                    s(&["-f", "dshow"])
                };
                a.extend(s(&["-i", dev]));
                a
            }
            Source::File(p) => {
                let mut a = s(&["-re", "-stream_loop", "-1", "-i"]);
                a.push(p.to_string_lossy().into_owned());
                a
            }
        }
    }
}

/// Splits a byte stream of concatenated JPEG images into individual frames.
#[derive(Default)]
pub struct JpegSplitter {
    buf: Vec<u8>,
    scanned: usize,
}

impl JpegSplitter {
    pub fn push(&mut self, data: &[u8]) -> Vec<Vec<u8>> {
        self.buf.extend_from_slice(data);
        let mut out = Vec::new();
        loop {
            // Drop garbage before the start-of-image marker.
            let Some(start) = self.buf.windows(2).position(|w| w == [0xFF, 0xD8]) else {
                let keep = usize::from(self.buf.last() == Some(&0xFF));
                self.buf.drain(..self.buf.len() - keep);
                self.scanned = 0;
                return out;
            };
            if start > 0 {
                self.buf.drain(..start);
                self.scanned = 0;
            }
            let from = self.scanned.max(2);
            match self.buf[from - 1..]
                .windows(2)
                .position(|w| w == [0xFF, 0xD9])
            {
                Some(p) => {
                    let end = from - 1 + p + 2;
                    out.push(self.buf.drain(..end).collect());
                    self.scanned = 0;
                }
                None => {
                    self.scanned = self.buf.len();
                    return out;
                }
            }
        }
    }
}

/// Runs ffmpeg and publishes decoded frames, restarting it if it exits.
pub async fn run(source: Source, fps: u32, width: u32, tx: broadcast::Sender<Frame>) -> Result<()> {
    loop {
        let mut child = Command::new(ffmpeg_bin())
            // .args(["-hide_banner", "-loglevel", "error"])
            .args(["-hide_banner", "-loglevel", "fatal"])
            .args(source.input_args())
            .args([
                "-vf",
                &format!("fps={fps},scale={width}:-2"),
                "-f",
                "image2pipe",
                "-c:v",
                "mjpeg",
                "-q:v",
                "5",
                "-",
            ])
            .stdout(Stdio::piped())
            .stdin(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .context("starting ffmpeg (is it installed? set FFMPEG to override)")?;
        let mut out = child.stdout.take().unwrap();
        let mut splitter = JpegSplitter::default();
        let mut chunk = vec![0u8; 64 * 1024];
        let mut got_frames = false;
        loop {
            let n = out.read(&mut chunk).await?;
            if n == 0 {
                break;
            }
            for f in splitter.push(&chunk[..n]) {
                got_frames = true;
                // No receivers is fine.
                let _ = tx.send(Arc::new(f));
            }
        }
        let status = child.wait().await?;
        if !got_frames {
            bail!("ffmpeg produced no frames ({status}); check the video source");
        }
        tracing::warn!("ffmpeg exited ({status}), restarting");
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
}

/// Encodes JPEG frames into an H.264 MP4 playable on Android.
pub async fn encode_clip(frames: &[Frame], fps: u32) -> Result<Vec<u8>> {
    let path = std::env::temp_dir().join(format!("santa-clip-{}.mp4", uuid::Uuid::new_v4()));
    let mut child = Command::new(ffmpeg_bin())
        .args([
            "-hide_banner",
            "-loglevel",
            // "error",
            "fatal",
            "-y",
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
            "libx264",
            "-preset",
            "veryfast",
            "-pix_fmt",
            "yuv420p",
            "-movflags",
            "+faststart",
        ])
        .arg(&path)
        .stdin(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .context("starting ffmpeg")?;
    let mut stdin = child.stdin.take().unwrap();
    for f in frames {
        stdin.write_all(f).await?;
    }
    drop(stdin);
    let status = child.wait().await?;
    let result = if status.success() {
        tokio::fs::read(&path).await.map_err(Into::into)
    } else {
        Err(anyhow::anyhow!("ffmpeg failed to encode clip: {status}"))
    };
    let _ = tokio::fs::remove_file(&path).await;
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    fn jpeg(payload: &[u8]) -> Vec<u8> {
        [&[0xFF, 0xD8][..], payload, &[0xFF, 0xD9]].concat()
    }

    #[test]
    fn splits_frames_across_chunk_boundaries() {
        let (a, b) = (jpeg(&[1, 2, 3]), jpeg(&[4, 0xFF, 0x00, 5]));
        let stream = [a.clone(), b.clone()].concat();
        for chunk_size in [1, 2, 3, 7, stream.len()] {
            let mut s = JpegSplitter::default();
            let frames: Vec<_> = stream.chunks(chunk_size).flat_map(|c| s.push(c)).collect();
            assert_eq!(
                frames,
                vec![a.clone(), b.clone()],
                "chunk size {chunk_size}"
            );
        }
    }

    #[test]
    fn skips_leading_garbage() {
        let a = jpeg(&[9, 9]);
        let mut s = JpegSplitter::default();
        assert_eq!(s.push(&[[0u8, 1, 0xFF].as_slice(), &a].concat()), vec![a]);
    }

    #[test]
    fn parses_sources() {
        assert_eq!(
            "webcam:/dev/video2".parse(),
            Ok(Source::Webcam("/dev/video2".into()))
        );
        assert_eq!("file:a.mp4".parse(), Ok(Source::File("a.mp4".into())));
        assert_eq!("b.mp4".parse(), Ok(Source::File("b.mp4".into())));
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn linux_webcam_requests_mjpeg_at_640x480() {
        let source = Source::Webcam("/dev/video2".into());
        assert_eq!(
            source.input_args(),
            [
                "-f",
                "v4l2",
                "-input_format",
                "mjpeg",
                "-video_size",
                "640x480",
                "-i",
                "/dev/video2",
            ]
        );
    }
}
