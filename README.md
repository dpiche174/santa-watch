# Santa Watch 🎅

Monitor video feeds for Santa.

```
 camera (laptop) ──events + clips──▶ cloud (Azure) ◀──REST/WebSocket── Android app
        ▲                                │  ▲                              │
        └──── WebRTC signaling ──────────┘  └── live video peer-to-peer ───┘
```

| Part           | Path                                 | Notes                                                                   |
| -------------- | ------------------------------------ | ----------------------------------------------------------------------- |
| Shared types   | [crates/proto](crates/proto)         | serde message types                                                     |
| Detector       | [crates/detector](crates/detector)   | ONNX CNN (tract) or built-in red/white color heuristic, plus debouncing |
| Camera service | [crates/camera](crates/camera)       | webcam or video file → detection → clip upload, WebRTC live stream      |
| Cloud service  | [crates/cloud](crates/cloud)         | axum, Postgres, Azure Blob, WebSocket notifications + signaling         |
| App core       | [crates/app-core](crates/app-core)   | Rust client for the app, exposed to Kotlin with UniFFI                  |
| Android app    | [android](android)                   | Kotlin/Compose UI, Media3 clip player, WebRTC live view                 |
| Azure infra    | [infra/main.bicep](infra/main.bicep) | Container Apps, ACR, Postgres, Storage                                  |

## Run locally

```sh
# 1. Cloud (in-memory store and local clip dir; set DATABASE_URL for Postgres, or use docker compose up)
APP_TOKEN=dev-app-token cargo run -p santa-cloud

# 2. Create a camera in the app (or with curl) to get a registration code
curl -H 'Authorization: Bearer dev-app-token' -H 'Content-Type: application/json' \
     -d '{"name":"Living room"}' localhost:8080/api/cameras

# 3. Register and run the camera (needs ffmpeg on PATH; override with FFMPEG=/path)
cargo run -p santa-camera -- register --server http://localhost:8080 --code ABCD1234
cargo run -p santa-camera -- run --source webcam            # or: --source santa-video.mp4
```

Useful `run` options: `--model model.onnx --model-size 28` (train one with [tools/train](tools/train/src/train/__init__.py);
without it the color heuristic is used), `--threshold`, `--confirm`, `--cooldown-secs`, `--pre-roll-secs`, `--post-roll-secs`.
Set `RUST_LOG=debug` to see per-frame scores.

## Training data

The Santa/not-Santa model is trained with the [Is That Santa? image classification data set](https://www.kaggle.com/datasets/deepcontractor/is-that-santa-image-classification/data).
The project stores the prepared images under `tools/train/data/santa` and `tools/train/data/not_santa`.

On Linux, webcam capture requires MJPEG support at 640×480. The `--width` option controls
the scaled output width, not the capture resolution.

Live view needs a STUN/TURN server reachable from both the camera and the phone. The camera config
(`~/.config/santa-camera/config.json`, `ice_servers`) and the app settings both accept `stun:host:port` or
`turn:host:port|user|password`. Behind symmetric NATs you will need a TURN server (e.g. coturn).

For a browser on the camera laptop, add `--web-port 8081` to `santa-camera run` and open
`http://127.0.0.1:8081/`. The viewer uses WebRTC and does not require the cloud for signaling.
It listens only on loopback, has no login, and is intended for local use only. The camera must
still be registered to start. FFmpeg must support the `libvpx` encoder.

## Android app

Requires the Android SDK + NDK, `rustup target add aarch64-linux-android x86_64-linux-android`, and Gradle
(run `gradle wrapper` in `android/` once to generate the wrapper).

```sh
cd android && gradle :app:assembleDebug
```

The Gradle build compiles `crates/app-core` for Android and generates the Kotlin bindings with `uniffi-bindgen`.
On first launch enter the server URL and the app token. A foreground service keeps a WebSocket open
so sightings notify you even when the app is closed (no Firebase).

## Deploy to Azure

`.github/workflows/deploy.yml` provisions `infra/main.bicep`, builds the Docker image into ACR and deploys the
Container App on every push to `main` that touches the cloud service.
Azure provides HTTPS for the generated hostname, which starts with `santawatch`.
Find the complete URL in the workflow summary or the `appUrl` deployment output.
No custom domain or certificate setup is required.

Repository configuration:

- Secrets: `AZURE_CLIENT_ID`, `AZURE_TENANT_ID`, `AZURE_SUBSCRIPTION_ID` (an app registration with a GitHub OIDC
  federated credential and Contributor on the resource group), `AZURE_RESOURCE_GROUP`, `PG_ADMIN_PASSWORD`
  (URL-safe characters only), and `APP_TOKEN` (the token the Android app uses).

The workflow runs automatically on matching pushes to `main`. To deploy a branch, run
**Deploy cloud service** manually in GitHub Actions and select the branch. Configure the
OIDC federated credential for that branch as well as `main`. The resource group must exist
before deployment; its location determines where resources are created.

Generate a 48-bit app token once, save it outside the repository, and configure the same value
as the GitHub `APP_TOKEN` secret and in the Android app:

```fish
bash scripts/generate-app-token.sh /secure/path/app-token
gh secret set APP_TOKEN < /secure/path/app-token
```

The script refuses to overwrite an existing file. Protect the file and retain it securely:
GitHub secrets cannot be read back. Rotating this token invalidates existing app credentials.

The cloud service keeps its WebSocket hub in memory, so the Container App is pinned to a single replica.

## Development

```sh
cargo test --workspace      # includes an end-to-end camera → cloud → app test using a fake ffmpeg
cargo clippy --workspace --all-targets -- -D warnings
```

Note: a global `~/.cargo/config.toml` that sets a non-existent linker (e.g. `-fuse-ld=/path/to/mold`) breaks
builds; fix the path or override with `RUSTFLAGS`.
