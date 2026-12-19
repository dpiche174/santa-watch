use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use santa_proto::{ServerToApp, ServerToCamera};
use tokio::sync::{broadcast, mpsc};
use uuid::Uuid;

use crate::{blob::BlobStore, store::Store};

/// Routes live notifications to apps and signaling messages to connected cameras.
pub struct Hub {
    apps: broadcast::Sender<ServerToApp>,
    cameras: Mutex<HashMap<Uuid, (u64, mpsc::UnboundedSender<ServerToCamera>)>>,
    next_conn: Mutex<u64>,
    pub(crate) clip_write: tokio::sync::Mutex<()>,
}

impl Default for Hub {
    fn default() -> Self {
        Self {
            apps: broadcast::channel(256).0,
            cameras: Default::default(),
            next_conn: Default::default(),
            clip_write: Default::default(),
        }
    }
}

impl Hub {
    pub fn subscribe(&self) -> broadcast::Receiver<ServerToApp> {
        self.apps.subscribe()
    }

    pub fn notify_apps(&self, msg: ServerToApp) {
        // No subscribers is fine.
        let _ = self.apps.send(msg);
    }

    /// Returns a connection id used to unregister only this connection.
    pub fn camera_connected(&self, id: Uuid, tx: mpsc::UnboundedSender<ServerToCamera>) -> u64 {
        let conn = {
            let mut n = self.next_conn.lock().unwrap();
            *n += 1;
            *n
        };
        self.cameras.lock().unwrap().insert(id, (conn, tx));
        self.notify_apps(ServerToApp::CameraStatus {
            camera_id: id,
            online: true,
        });
        conn
    }

    pub fn camera_disconnected(&self, id: Uuid, conn: u64) {
        let mut g = self.cameras.lock().unwrap();
        if g.get(&id).is_some_and(|(c, _)| *c == conn) {
            g.remove(&id);
            drop(g);
            self.notify_apps(ServerToApp::CameraStatus {
                camera_id: id,
                online: false,
            });
        }
    }

    /// Drops the camera's sender, which closes its WebSocket.
    pub fn disconnect_camera(&self, id: Uuid) {
        if self.cameras.lock().unwrap().remove(&id).is_some() {
            self.notify_apps(ServerToApp::CameraStatus {
                camera_id: id,
                online: false,
            });
        }
    }

    pub fn is_online(&self, id: Uuid) -> bool {
        self.cameras.lock().unwrap().contains_key(&id)
    }

    /// Returns false if the camera is not connected.
    pub fn send_to_camera(&self, id: Uuid, msg: ServerToCamera) -> bool {
        self.cameras
            .lock()
            .unwrap()
            .get(&id)
            .is_some_and(|(_, tx)| tx.send(msg).is_ok())
    }
}

#[derive(Clone)]
pub struct AppState {
    pub store: Arc<dyn Store>,
    pub blobs: Arc<dyn BlobStore>,
    pub hub: Arc<Hub>,
    pub app_token: Arc<String>,
}
