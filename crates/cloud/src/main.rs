use std::sync::Arc;

use anyhow::{Context, Result};
use santa_cloud::{
    blob::{AzureBlobStore, BlobStore, LocalBlobStore},
    pg::PgStore,
    routes::router,
    state::{AppState, Hub},
    store::{MemoryStore, Store},
};

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .init();

    let app_token = std::env::var("APP_TOKEN").context("APP_TOKEN must be set")?;
    let store: Arc<dyn Store> = match std::env::var("DATABASE_URL") {
        Ok(url) => Arc::new(PgStore::connect(&url).await?),
        Err(_) => {
            tracing::warn!("DATABASE_URL not set, using in-memory store");
            Arc::new(MemoryStore::default())
        }
    };
    let blobs: Arc<dyn BlobStore> = match std::env::var("AZURE_BLOB_CONTAINER_URL") {
        Ok(url) => Arc::new(AzureBlobStore::new(&url)?),
        Err(_) => {
            let dir = std::env::var("CLIP_DIR").unwrap_or_else(|_| "./clips".into());
            tracing::warn!("AZURE_BLOB_CONTAINER_URL not set, storing clips in {dir}");
            Arc::new(LocalBlobStore::new(dir))
        }
    };

    let state = AppState {
        store,
        blobs,
        hub: Arc::new(Hub::default()),
        app_token: Arc::new(app_token),
    };
    let addr = format!(
        "0.0.0.0:{}",
        std::env::var("PORT").unwrap_or_else(|_| "8080".into())
    );
    let listener = tokio::net::TcpListener::bind(&addr).await?;
    tracing::info!("listening on {addr}");
    axum::serve(listener, router(state)).await?;
    Ok(())
}
