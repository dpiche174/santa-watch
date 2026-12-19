use std::sync::{
    atomic::{AtomicU16, Ordering},
    Arc,
};

use axum::{extract::State, http::StatusCode, routing::delete, Router};
use santa_cloud::blob::{AzureBlobStore, BlobStore};

#[tokio::test]
async fn azure_delete_handles_missing_blob_and_surfaces_errors() {
    let status = Arc::new(AtomicU16::new(202));
    let app = Router::new()
        .route(
            "/clips/{key}",
            delete(
                |State(status): State<Arc<AtomicU16>>, uri: axum::http::Uri| async move {
                    assert_eq!(uri.path(), "/clips/test.mp4");
                    assert_eq!(uri.query(), Some("sig=example"));
                    match status.load(Ordering::SeqCst) {
                        404 => (StatusCode::NOT_FOUND, [("x-ms-error-code", "BlobNotFound")]),
                        410 => (
                            StatusCode::NOT_FOUND,
                            [("x-ms-error-code", "ContainerNotFound")],
                        ),
                        code => (
                            StatusCode::from_u16(code).unwrap(),
                            [("x-ms-error-code", "")],
                        ),
                    }
                },
            ),
        )
        .with_state(status.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let store = AzureBlobStore::new(&format!("http://{address}/clips?sig=example")).unwrap();
    assert!(store.delete("test.mp4").await.is_ok());
    status.store(404, Ordering::SeqCst);
    assert!(store.delete("test.mp4").await.is_ok());
    status.store(410, Ordering::SeqCst);
    assert!(store.delete("test.mp4").await.is_err());
    status.store(403, Ordering::SeqCst);
    assert!(store.delete("test.mp4").await.is_err());
    server.abort();
}
