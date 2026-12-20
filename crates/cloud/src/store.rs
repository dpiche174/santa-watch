use std::collections::HashMap;
use std::sync::Mutex;

use anyhow::Result;
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use santa_proto::{Camera, SantaEvent};
use sha2::{Digest, Sha256};
use uuid::Uuid;

pub fn hash_token(token: &str) -> String {
    hex::encode(Sha256::digest(token.as_bytes()))
}

pub fn random_token() -> String {
    format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple())
}

pub fn registration_code() -> String {
    Uuid::new_v4().simple().to_string()[..8].to_uppercase()
}

/// Metadata persistence. `online` in returned cameras is always false; the hub fills it in.
#[async_trait]
pub trait Store: Send + Sync {
    async fn create_camera(&self, name: &str) -> Result<(Camera, String)>;
    /// Consumes the registration code and stores the hash of the new camera token.
    async fn register_camera(&self, code: &str, token_hash: &str) -> Result<Option<Uuid>>;
    async fn camera_by_token_hash(&self, token_hash: &str) -> Result<Option<Camera>>;
    async fn get_camera(&self, id: Uuid) -> Result<Option<Camera>>;
    async fn list_cameras(&self) -> Result<Vec<Camera>>;
    async fn delete_camera(&self, id: Uuid) -> Result<bool>;
    async fn create_event(
        &self,
        camera: &Camera,
        detected_at: DateTime<Utc>,
        confidence: f32,
    ) -> Result<SantaEvent>;
    async fn set_clip(&self, event_id: Uuid, has_clip: bool) -> Result<Option<SantaEvent>>;
    async fn get_event(&self, id: Uuid) -> Result<Option<SantaEvent>>;
    async fn delete_event(&self, id: Uuid) -> Result<bool>;
    /// Newest first.
    async fn list_events(
        &self,
        since: Option<DateTime<Utc>>,
        limit: i64,
    ) -> Result<Vec<SantaEvent>>;
}

#[derive(Default)]
struct MemInner {
    cameras: HashMap<Uuid, Camera>,
    codes: HashMap<String, Uuid>,
    tokens: HashMap<String, Uuid>,
    events: Vec<SantaEvent>,
}

#[derive(Default)]
pub struct MemoryStore {
    inner: Mutex<MemInner>,
}

#[async_trait]
impl Store for MemoryStore {
    async fn create_camera(&self, name: &str) -> Result<(Camera, String)> {
        let mut g = self.inner.lock().unwrap();
        let cam = Camera {
            id: Uuid::new_v4(),
            name: name.to_string(),
            registered: false,
            online: false,
            created_at: Utc::now(),
        };
        let code = registration_code();
        g.codes.insert(code.clone(), cam.id);
        g.cameras.insert(cam.id, cam.clone());
        Ok((cam, code))
    }

    async fn register_camera(&self, code: &str, token_hash: &str) -> Result<Option<Uuid>> {
        let mut g = self.inner.lock().unwrap();
        let Some(id) = g.codes.remove(code) else {
            return Ok(None);
        };
        g.tokens.insert(token_hash.to_string(), id);
        if let Some(c) = g.cameras.get_mut(&id) {
            c.registered = true;
        }
        Ok(Some(id))
    }

    async fn camera_by_token_hash(&self, token_hash: &str) -> Result<Option<Camera>> {
        let g = self.inner.lock().unwrap();
        Ok(g.tokens
            .get(token_hash)
            .and_then(|id| g.cameras.get(id))
            .cloned())
    }

    async fn get_camera(&self, id: Uuid) -> Result<Option<Camera>> {
        Ok(self.inner.lock().unwrap().cameras.get(&id).cloned())
    }

    async fn list_cameras(&self) -> Result<Vec<Camera>> {
        let mut v: Vec<_> = self
            .inner
            .lock()
            .unwrap()
            .cameras
            .values()
            .cloned()
            .collect();
        v.sort_by_key(|c| c.created_at);
        Ok(v)
    }

    async fn delete_camera(&self, id: Uuid) -> Result<bool> {
        let mut g = self.inner.lock().unwrap();
        g.tokens.retain(|_, v| *v != id);
        g.codes.retain(|_, v| *v != id);
        g.events.retain(|e| e.camera_id != id);
        Ok(g.cameras.remove(&id).is_some())
    }

    async fn create_event(
        &self,
        camera: &Camera,
        detected_at: DateTime<Utc>,
        confidence: f32,
    ) -> Result<SantaEvent> {
        let ev = SantaEvent {
            id: Uuid::new_v4(),
            camera_id: camera.id,
            camera_name: camera.name.clone(),
            detected_at,
            confidence,
            has_clip: false,
        };
        self.inner.lock().unwrap().events.push(ev.clone());
        Ok(ev)
    }

    async fn set_clip(&self, event_id: Uuid, has_clip: bool) -> Result<Option<SantaEvent>> {
        let mut g = self.inner.lock().unwrap();
        Ok(g.events.iter_mut().find(|e| e.id == event_id).map(|e| {
            e.has_clip = has_clip;
            e.clone()
        }))
    }

    async fn get_event(&self, id: Uuid) -> Result<Option<SantaEvent>> {
        Ok(self
            .inner
            .lock()
            .unwrap()
            .events
            .iter()
            .find(|e| e.id == id)
            .cloned())
    }

    async fn delete_event(&self, id: Uuid) -> Result<bool> {
        let mut g = self.inner.lock().unwrap();
        let Some(index) = g.events.iter().position(|event| event.id == id) else {
            return Ok(false);
        };
        g.events.remove(index);
        Ok(true)
    }

    async fn list_events(
        &self,
        since: Option<DateTime<Utc>>,
        limit: i64,
    ) -> Result<Vec<SantaEvent>> {
        let g = self.inner.lock().unwrap();
        let mut v: Vec<_> = g
            .events
            .iter()
            .filter(|e| since.is_none_or(|s| e.detected_at > s))
            .cloned()
            .collect();
        v.sort_by_key(|a| std::cmp::Reverse(a.detected_at));
        v.truncate(limit.max(0) as usize);
        Ok(v)
    }
}
