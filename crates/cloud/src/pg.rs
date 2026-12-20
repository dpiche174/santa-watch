use anyhow::Result;
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use santa_proto::{Camera, SantaEvent};
use sqlx::{postgres::PgPoolOptions, PgPool, Row};
use uuid::Uuid;

use crate::store::{registration_code, Store};

pub struct PgStore {
    pool: PgPool,
}

impl PgStore {
    pub async fn connect(url: &str) -> Result<Self> {
        let pool = PgPoolOptions::new()
            .max_connections(10)
            .connect(url)
            .await?;
        sqlx::migrate!("./migrations").run(&pool).await?;
        Ok(Self { pool })
    }
}

fn camera_from(r: &sqlx::postgres::PgRow) -> Result<Camera> {
    Ok(Camera {
        id: r.try_get("id")?,
        name: r.try_get("name")?,
        registered: r.try_get("registered")?,
        online: false,
        created_at: r.try_get("created_at")?,
    })
}

fn event_from(r: &sqlx::postgres::PgRow) -> Result<SantaEvent> {
    Ok(SantaEvent {
        id: r.try_get("id")?,
        camera_id: r.try_get("camera_id")?,
        camera_name: r.try_get("camera_name")?,
        detected_at: r.try_get("detected_at")?,
        confidence: r.try_get("confidence")?,
        has_clip: r.try_get("has_clip")?,
    })
}

const CAMERA_COLS: &str = "id, name, created_at, (token_hash IS NOT NULL) AS registered";
const EVENT_SELECT: &str =
    "SELECT e.id, e.camera_id, c.name AS camera_name, e.detected_at, e.confidence, e.has_clip \
                            FROM events e JOIN cameras c ON c.id = e.camera_id";

#[async_trait]
impl Store for PgStore {
    async fn create_camera(&self, name: &str) -> Result<(Camera, String)> {
        let id = Uuid::new_v4();
        let code = registration_code();
        let r = sqlx::query(&format!(
            "INSERT INTO cameras (id, name, registration_code) VALUES ($1, $2, $3) RETURNING {CAMERA_COLS}"
        ))
        .bind(id)
        .bind(name)
        .bind(&code)
        .fetch_one(&self.pool)
        .await?;
        Ok((camera_from(&r)?, code))
    }

    async fn register_camera(&self, code: &str, token_hash: &str) -> Result<Option<Uuid>> {
        let r = sqlx::query(
            "UPDATE cameras SET token_hash = $1, registration_code = NULL \
             WHERE registration_code = $2 RETURNING id",
        )
        .bind(token_hash)
        .bind(code)
        .fetch_optional(&self.pool)
        .await?;
        Ok(r.map(|r| r.get("id")))
    }

    async fn camera_by_token_hash(&self, token_hash: &str) -> Result<Option<Camera>> {
        let r = sqlx::query(&format!(
            "SELECT {CAMERA_COLS} FROM cameras WHERE token_hash = $1"
        ))
        .bind(token_hash)
        .fetch_optional(&self.pool)
        .await?;
        r.as_ref().map(camera_from).transpose()
    }

    async fn get_camera(&self, id: Uuid) -> Result<Option<Camera>> {
        let r = sqlx::query(&format!("SELECT {CAMERA_COLS} FROM cameras WHERE id = $1"))
            .bind(id)
            .fetch_optional(&self.pool)
            .await?;
        r.as_ref().map(camera_from).transpose()
    }

    async fn list_cameras(&self) -> Result<Vec<Camera>> {
        let rows = sqlx::query(&format!(
            "SELECT {CAMERA_COLS} FROM cameras ORDER BY created_at"
        ))
        .fetch_all(&self.pool)
        .await?;
        rows.iter().map(camera_from).collect()
    }

    async fn delete_camera(&self, id: Uuid) -> Result<bool> {
        let r = sqlx::query("DELETE FROM cameras WHERE id = $1")
            .bind(id)
            .execute(&self.pool)
            .await?;
        Ok(r.rows_affected() > 0)
    }

    async fn create_event(
        &self,
        camera: &Camera,
        detected_at: DateTime<Utc>,
        confidence: f32,
    ) -> Result<SantaEvent> {
        let id = Uuid::new_v4();
        sqlx::query(
            "INSERT INTO events (id, camera_id, detected_at, confidence) VALUES ($1, $2, $3, $4)",
        )
        .bind(id)
        .bind(camera.id)
        .bind(detected_at)
        .bind(confidence)
        .execute(&self.pool)
        .await?;
        Ok(SantaEvent {
            id,
            camera_id: camera.id,
            camera_name: camera.name.clone(),
            detected_at,
            confidence,
            has_clip: false,
        })
    }

    async fn set_clip(&self, event_id: Uuid, has_clip: bool) -> Result<Option<SantaEvent>> {
        let n = sqlx::query("UPDATE events SET has_clip = $2 WHERE id = $1")
            .bind(event_id)
            .bind(has_clip)
            .execute(&self.pool)
            .await?
            .rows_affected();
        if n == 0 {
            return Ok(None);
        }
        self.get_event(event_id).await
    }

    async fn get_event(&self, id: Uuid) -> Result<Option<SantaEvent>> {
        let r = sqlx::query(&format!("{EVENT_SELECT} WHERE e.id = $1"))
            .bind(id)
            .fetch_optional(&self.pool)
            .await?;
        r.as_ref().map(event_from).transpose()
    }

    async fn delete_event(&self, id: Uuid) -> Result<bool> {
        let result = sqlx::query("DELETE FROM events WHERE id = $1")
            .bind(id)
            .execute(&self.pool)
            .await?;
        Ok(result.rows_affected() > 0)
    }

    async fn list_events(
        &self,
        since: Option<DateTime<Utc>>,
        limit: i64,
    ) -> Result<Vec<SantaEvent>> {
        let rows = sqlx::query(&format!(
            "{EVENT_SELECT} WHERE ($1::timestamptz IS NULL OR e.detected_at > $1) ORDER BY e.detected_at DESC LIMIT $2"
        ))
        .bind(since)
        .bind(limit)
        .fetch_all(&self.pool)
        .await?;
        rows.iter().map(event_from).collect()
    }
}
