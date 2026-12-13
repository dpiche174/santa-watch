//! Types shared by the camera, cloud service and app core.
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Camera {
    pub id: Uuid,
    pub name: String,
    pub registered: bool,
    pub online: bool,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct CreateCameraRequest {
    pub name: String,
}

/// Returned to the app; the code is entered on the camera to register it.
#[derive(Debug, Serialize, Deserialize)]
pub struct CreateCameraResponse {
    pub camera: Camera,
    pub registration_code: String,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct RegisterCameraRequest {
    pub registration_code: String,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct RegisterCameraResponse {
    pub camera_id: Uuid,
    pub token: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SantaEvent {
    pub id: Uuid,
    pub camera_id: Uuid,
    pub camera_name: String,
    pub detected_at: DateTime<Utc>,
    pub confidence: f32,
    pub has_clip: bool,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct CreateEventRequest {
    pub detected_at: DateTime<Utc>,
    pub confidence: f32,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct CreateEventResponse {
    pub id: Uuid,
}

/// WebSocket messages sent by the cloud to an app.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ServerToApp {
    /// A new Santa sighting (clip may follow via `ClipReady`).
    Event {
        event: SantaEvent,
    },
    ClipReady {
        event: SantaEvent,
    },
    CameraStatus {
        camera_id: Uuid,
        online: bool,
    },
    /// WebRTC signaling from a camera.
    LiveAnswer {
        camera_id: Uuid,
        session_id: Uuid,
        sdp: String,
    },
    LiveCandidate {
        camera_id: Uuid,
        session_id: Uuid,
        candidate: String,
    },
    LiveError {
        camera_id: Uuid,
        session_id: Uuid,
        message: String,
    },
}

/// WebSocket messages sent by an app to the cloud.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AppToServer {
    LiveOffer {
        camera_id: Uuid,
        session_id: Uuid,
        sdp: String,
    },
    LiveCandidate {
        camera_id: Uuid,
        session_id: Uuid,
        candidate: String,
    },
    LiveStop {
        camera_id: Uuid,
        session_id: Uuid,
    },
}

/// WebSocket messages sent by the cloud to a camera.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ServerToCamera {
    LiveOffer { session_id: Uuid, sdp: String },
    LiveCandidate { session_id: Uuid, candidate: String },
    LiveStop { session_id: Uuid },
}

/// WebSocket messages sent by a camera to the cloud.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum CameraToServer {
    LiveAnswer { session_id: Uuid, sdp: String },
    LiveCandidate { session_id: Uuid, candidate: String },
    LiveError { session_id: Uuid, message: String },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn app_message_roundtrip() {
        let m = AppToServer::LiveOffer {
            camera_id: Uuid::nil(),
            session_id: Uuid::nil(),
            sdp: "v=0".into(),
        };
        let s = serde_json::to_string(&m).unwrap();
        assert!(s.contains("\"type\":\"live_offer\""));
        assert_eq!(serde_json::from_str::<AppToServer>(&s).unwrap(), m);
    }
}
