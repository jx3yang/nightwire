//! Authenticated read-only invalidation feed. All writes still use /v1 with
//! request IDs. A disconnected subscriber can resume from its last cursor.
use super::*;
use base64::{Engine, engine::general_purpose::STANDARD};
use futures_util::{SinkExt, StreamExt};
use tokio_websockets::{Limits, Message, ServerBuilder};
static STREAMS: Semaphore = Semaphore::const_new(16);

pub(super) fn upgrade<F, Fut>(req: Request<Incoming>, handler: F) -> Reply
where
    F: Fn(Value) -> Fut + Send + 'static,
    Fut: Future<Output = Result<Value>> + Send,
{
    let bad = || response(StatusCode::BAD_REQUEST, vec![]);
    let header = |name: &str| {
        req.headers()
            .get(name)
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default()
    };
    let key = header("sec-websocket-key");
    let Some(mut after) = req
        .uri()
        .query()
        .and_then(|s| s.strip_prefix("after="))
        .and_then(|s| s.parse::<u64>().ok())
    else {
        return bad();
    };
    if !header("upgrade").eq_ignore_ascii_case("websocket")
        || !header("connection")
            .split(',')
            .any(|s| s.trim().eq_ignore_ascii_case("upgrade"))
        || header("sec-websocket-version") != "13"
        || !STANDARD.decode(key).is_ok_and(|b| b.len() == 16)
    {
        return bad();
    }
    let Ok(permit) = STREAMS.try_acquire() else {
        return response(StatusCode::SERVICE_UNAVAILABLE, vec![]);
    };
    let accept = STANDARD.encode(
        sha1_smol::Sha1::from(format!("{key}258EAFA5-E914-47DA-95CA-C5AB0DC85B11"))
            .digest()
            .bytes(),
    );
    tokio::spawn(async move {
        let _permit = permit;
        let Ok(io) = hyper::upgrade::on(req).await else {
            return;
        };
        let mut stream = ServerBuilder::new()
            .limits(Limits::default().max_payload_len(Some(1024)))
            .serve(TokioIo::new(io));
        loop {
            let lookup = handler(serde_json::json!({"op":"events","after":after,"wait_ms":15000}));
            tokio::pin!(lookup);
            let batch = loop {
                tokio::select! {
                    result=&mut lookup=>match result{Ok(v)=>break v,Err(_)=>return},
                    message=stream.next()=>match message{
                        Some(Ok(m)) if m.is_ping() || m.is_pong()=>continue,
                        _=>return
                    }
                }
            };
            let Some(cursor) = batch["cursor"].as_u64() else {
                return;
            };
            after = cursor;
            if !matches!(
                timeout(
                    Duration::from_secs(5),
                    stream.send(Message::text(batch.to_string()))
                )
                .await,
                Ok(Ok(()))
            ) {
                break;
            }
        }
    });
    Response::builder()
        .status(StatusCode::SWITCHING_PROTOCOLS)
        .header("Connection", "Upgrade")
        .header("Upgrade", "websocket")
        .header("Sec-WebSocket-Accept", accept)
        .body(Full::new(Bytes::new()))
        .unwrap()
}
