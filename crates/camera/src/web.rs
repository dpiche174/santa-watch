//! Loopback-only browser viewer and WebRTC signaling.

use axum::{
    extract::{
        ws::{Message, WebSocket, WebSocketUpgrade},
        State,
    },
    response::{Html, IntoResponse, Response},
    routing::get,
    Router,
};
use futures_util::{SinkExt, StreamExt};
use santa_proto::{CameraToServer, ServerToCamera};
use tokio::{
    net::TcpListener,
    sync::{broadcast, mpsc},
};
use uuid::Uuid;

use crate::{live::LiveManager, source::Frame};

#[derive(Clone)]
struct WebState {
    frames: broadcast::Sender<Frame>,
    fps: u32,
}

pub async fn serve(
    listener: TcpListener,
    frames: broadcast::Sender<Frame>,
    fps: u32,
) -> anyhow::Result<()> {
    let app = router(WebState { frames, fps });
    axum::serve(listener, app).await?;
    Ok(())
}

fn router(state: WebState) -> Router {
    Router::new()
        .route("/", get(index))
        .route("/ws", get(upgrade))
        .with_state(state)
}

async fn index() -> Response {
    Html(include_str!("viewer.html")).into_response()
}

async fn upgrade(State(state): State<WebState>, ws: WebSocketUpgrade) -> Response {
    ws.max_message_size(64 * 1024)
        .on_upgrade(move |socket| session(socket, state))
}

async fn session(socket: WebSocket, state: WebState) {
    let (mut sink, mut stream) = socket.split();
    let (out_tx, mut out_rx) = mpsc::unbounded_channel::<CameraToServer>();
    let mut live = LiveManager::new(state.frames, state.fps, vec![], out_tx);
    let mut id: Option<Uuid> = None;
    loop {
        tokio::select! {
            Some(message) = out_rx.recv() => {
                match serde_json::to_string(&message) {
                    Ok(text) => {
                        if sink.send(Message::Text(text.into())).await.is_err() {
                            break;
                        }
                    }
                    Err(error) => {
                        tracing::warn!("browser signaling serialization failed: {error}");
                        break;
                    }
                }
            }
            incoming = stream.next() => match incoming {
                Some(Ok(Message::Text(text))) => {
                    let message = match serde_json::from_str::<ServerToCamera>(&text) {
                        Ok(message) => message,
                        Err(error) => {
                            tracing::warn!("invalid browser signaling message: {error}");
                            break;
                        }
                    };
                    let message_id = match &message {
                        ServerToCamera::LiveOffer { session_id, .. }
                        | ServerToCamera::LiveCandidate { session_id, .. }
                        | ServerToCamera::LiveStop { session_id } => *session_id,
                    };
                    if id.is_none() && matches!(message, ServerToCamera::LiveOffer { .. }) {
                        id = Some(message_id);
                    } else if id != Some(message_id) || matches!(message, ServerToCamera::LiveOffer { .. }) {
                        tracing::warn!("unexpected browser signaling session or repeated offer");
                        break;
                    }
                    live.handle(message).await;
                }
                Some(Ok(Message::Close(_))) | None => break,
                Some(Err(error)) => {
                    tracing::debug!("browser signaling disconnected: {error}");
                    break;
                }
                Some(Ok(_)) => {}
            }
        }
    }
    live.stop_all().await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use reqwest::{header, StatusCode};
    use tokio_tungstenite::tungstenite::{
        client::IntoClientRequest, http::HeaderValue, Message as ClientMessage,
    };

    #[tokio::test]
    async fn viewer_rejects_untrusted_origins_and_signals_offers() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let (frames, _) = broadcast::channel(8);
        let server = tokio::spawn(serve(listener, frames, 10));
        let http = reqwest::Client::new();
        let url = format!("http://{address}");
        let page = http.get(&url).send().await.unwrap();
        assert_eq!(page.status(), StatusCode::OK);
        assert!(page.text().await.unwrap().contains("RTCPeerConnection"));

        let ws_url = format!("ws://{address}/ws");
        let mut bad = ws_url.as_str().into_client_request().unwrap();
        bad.headers_mut().insert(
            header::ORIGIN,
            HeaderValue::from_static("https://attacker.example"),
        );
        assert!(tokio_tungstenite::connect_async(bad).await.is_err());
        let mut good = ws_url.as_str().into_client_request().unwrap();
        good.headers_mut()
            .insert(header::ORIGIN, format!("http://{address}").parse().unwrap());
        let (mut socket, _) = tokio_tungstenite::connect_async(good).await.unwrap();

        use webrtc::{
            api::{media_engine::MediaEngine, APIBuilder},
            peer_connection::configuration::RTCConfiguration,
            rtp_transceiver::{
                rtp_codec::RTPCodecType, rtp_transceiver_direction::RTCRtpTransceiverDirection,
                RTCRtpTransceiverInit,
            },
        };
        let mut media = MediaEngine::default();
        media.register_default_codecs().unwrap();
        let peer = APIBuilder::new()
            .with_media_engine(media)
            .build()
            .new_peer_connection(RTCConfiguration::default())
            .await
            .unwrap();
        peer.add_transceiver_from_kind(
            RTPCodecType::Video,
            Some(RTCRtpTransceiverInit {
                direction: RTCRtpTransceiverDirection::Recvonly,
                send_encodings: vec![],
            }),
        )
        .await
        .unwrap();
        let offer = peer.create_offer(None).await.unwrap();
        let session_id = Uuid::new_v4();
        let message = ServerToCamera::LiveOffer {
            session_id,
            sdp: offer.sdp,
        };
        socket
            .send(ClientMessage::Text(
                serde_json::to_string(&message).unwrap().into(),
            ))
            .await
            .unwrap();
        let answer = tokio::time::timeout(std::time::Duration::from_secs(10), async {
            loop {
                let message = socket.next().await.unwrap().unwrap();
                if let ClientMessage::Text(text) = message {
                    if let CameraToServer::LiveAnswer {
                        session_id: id,
                        sdp,
                    } = serde_json::from_str(&text).unwrap()
                    {
                        assert_eq!(id, session_id);
                        break sdp;
                    }
                }
            }
        })
        .await
        .unwrap();
        assert!(answer.contains("VP8/90000"));
        socket.close(None).await.unwrap();
        peer.close().await.unwrap();
        server.abort();
    }
}
