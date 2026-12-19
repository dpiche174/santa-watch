use std::path::PathBuf;

use anyhow::{bail, Context, Result};
use async_trait::async_trait;

/// Storage for video clips.
#[async_trait]
pub trait BlobStore: Send + Sync {
    async fn put(&self, key: &str, data: Vec<u8>) -> Result<()>;
    async fn get(&self, key: &str) -> Result<Option<Vec<u8>>>;
    /// Delete a blob, succeeding if it is already absent.
    async fn delete(&self, key: &str) -> Result<()>;
}

/// Local filesystem store, used for development.
pub struct LocalBlobStore {
    root: PathBuf,
}

impl LocalBlobStore {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    fn path(&self, key: &str) -> Result<PathBuf> {
        if key.contains('/') || key.contains('\\') || key.contains("..") {
            bail!("invalid blob key");
        }
        Ok(self.root.join(key))
    }
}

#[async_trait]
impl BlobStore for LocalBlobStore {
    async fn put(&self, key: &str, data: Vec<u8>) -> Result<()> {
        tokio::fs::create_dir_all(&self.root).await?;
        tokio::fs::write(self.path(key)?, data).await?;
        Ok(())
    }

    async fn get(&self, key: &str) -> Result<Option<Vec<u8>>> {
        match tokio::fs::read(self.path(key)?).await {
            Ok(d) => Ok(Some(d)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    async fn delete(&self, key: &str) -> Result<()> {
        match tokio::fs::remove_file(self.path(key)?).await {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e.into()),
        }
    }
}

/// Azure Blob Storage through a container SAS URL
/// (`https://<account>.blob.core.windows.net/<container>?<sas>`).
pub struct AzureBlobStore {
    client: reqwest::Client,
    base: String,
    sas: String,
}

impl AzureBlobStore {
    pub fn new(container_sas_url: &str) -> Result<Self> {
        let (base, sas) = container_sas_url
            .split_once('?')
            .context("container URL must include a SAS token")?;
        Ok(Self {
            client: reqwest::Client::new(),
            base: base.trim_end_matches('/').to_string(),
            sas: sas.to_string(),
        })
    }

    fn url(&self, key: &str) -> String {
        format!("{}/{}?{}", self.base, key, self.sas)
    }
}

#[async_trait]
impl BlobStore for AzureBlobStore {
    async fn put(&self, key: &str, data: Vec<u8>) -> Result<()> {
        self.client
            .put(self.url(key))
            .header("x-ms-blob-type", "BlockBlob")
            .header("x-ms-version", "2022-11-02")
            .header("content-type", "video/mp4")
            .body(data)
            .send()
            .await?
            .error_for_status()?;
        Ok(())
    }

    async fn get(&self, key: &str) -> Result<Option<Vec<u8>>> {
        let resp = self
            .client
            .get(self.url(key))
            .header("x-ms-version", "2022-11-02")
            .send()
            .await?;
        if resp.status() == reqwest::StatusCode::NOT_FOUND {
            return Ok(None);
        }

        Ok(Some(resp.error_for_status()?.bytes().await?.to_vec()))
    }

    async fn delete(&self, key: &str) -> Result<()> {
        let resp = self
            .client
            .delete(self.url(key))
            .header("x-ms-version", "2022-11-02")
            .send()
            .await?;
        if resp.status() == reqwest::StatusCode::NOT_FOUND
            && resp
                .headers()
                .get("x-ms-error-code")
                .is_some_and(|code| code == "BlobNotFound")
        {
            return Ok(());
        }
        resp.error_for_status()?;
        Ok(())
    }
}
