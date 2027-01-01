//! Authenticated loopback RPC. The remote TLS endpoint is Tailscale Serve.
pub mod config;
pub mod documents;
pub mod phones;
pub mod pictures;
mod stream;

use anyhow::{Result, ensure};
use http_body_util::{BodyExt, Full, Limited};
use hyper::{
    Method, Request, Response, StatusCode,
    body::{Bytes, Incoming},
    header::{AUTHORIZATION, CACHE_CONTROL, CONTENT_TYPE, HeaderValue, ORIGIN},
    server::conn::http1,
    service::service_fn,
};
use hyper_util::rt::{TokioIo, TokioTimer};
use reqwest::{Client, Url};
use serde_json::Value;
use std::{
    convert::Infallible,
    net::SocketAddr,
    sync::{Arc, LazyLock},
    time::Duration,
};
use subtle::ConstantTimeEq;
use tokio::{net::TcpListener, sync::Semaphore, time::timeout};

const REQUEST_LIMIT: usize = 1024 * 1024;
const RESPONSE_LIMIT: usize = 8 * REQUEST_LIMIT;
// Keep ordinary messages small. Only authenticated picture transfers use
// the separate, bounded JSON envelope (base64 + metadata).
pub const PICTURE_LIMIT: usize = 64 * REQUEST_LIMIT;

fn pictures_op(body: &Value) -> bool {
    matches!(
        body["op"].as_str(),
        Some("send_images" | "steer_images" | "picture")
    )
}

pub fn validate_secret(secret: &str) -> Result<()> {
    ensure!(
        secret.len() == 64
            && secret
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)),
        "Invalid pairing key"
    );
    Ok(())
}

// Parse once, then require canonical origin syntax. Reject URL tricks such
// as user info, normalized paths and alternate decimal/hex IP spellings.
fn origin(input: &str) -> Result<Url> {
    let url = Url::parse(input).map_err(|_| anyhow::anyhow!("Invalid machine URL"))?;
    let authority = url.origin().ascii_serialization();
    let host = url.host_str().unwrap_or_default();
    let allowed = match url.scheme() {
        "http" => matches!(host, "127.0.0.1" | "[::1]"),
        "https" => host.strip_suffix(".ts.net").is_some_and(|name| {
            name.contains('.')
                && name.split('.').all(|label| {
                    !label.is_empty()
                        && !label.starts_with('-')
                        && !label.ends_with('-')
                        && label
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b == b'-')
                })
        }),
        _ => false,
    };
    ensure!(
        allowed
            && url.port_or_known_default() != Some(0)
            && input
                .strip_suffix('/')
                .unwrap_or(input)
                .eq_ignore_ascii_case(&authority),
        "Use a loopback HTTP origin or a private HTTPS machine.tailnet.ts.net origin"
    );
    Ok(url)
}

pub fn validate_url(input: &str) -> Result<()> {
    origin(input).map(|_| ())
}

// Keep one connection pool across dashboard refreshes. A request can start
// work, so don't follow redirects, forward via system proxies or retry it.
static CLIENT: LazyLock<reqwest::Result<Client>> = LazyLock::new(|| {
    Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .connect_timeout(Duration::from_secs(8))
        .timeout(Duration::from_secs(30))
        .pool_max_idle_per_host(1)
        .build()
});

pub async fn request(url: &str, secret: &str, body: Value) -> Result<Value> {
    let mut target = origin(url)?;
    let pictures = pictures_op(&body);
    target.set_path(if pictures { "/v1/pictures" } else { "/v1" });
    validate_secret(secret)?;
    let serialized = serde_json::to_vec(&body)?;
    drop(body);
    ensure!(
        serialized.len()
            <= if pictures {
                PICTURE_LIMIT
            } else {
                REQUEST_LIMIT
            },
        "Machine request too large"
    );
    let mut auth = HeaderValue::from_str(&format!("Bearer {secret}"))?;
    auth.set_sensitive(true);
    let mut reply = CLIENT
        .as_ref()
        .map_err(|_| anyhow::anyhow!("HTTPS unavailable"))?
        .post(target)
        .header(AUTHORIZATION, auth)
        .header(CONTENT_TYPE, "application/json")
        .body(serialized)
        .send()
        .await
        .map_err(|_| anyhow::anyhow!("Machine connection failed. Check status before retrying."))?;
    ensure!(
        reply.status() != StatusCode::UNAUTHORIZED,
        "Machine pairing rejected"
    );
    ensure!(
        reply.status() == StatusCode::OK,
        "Machine request failed ({})",
        reply.status().as_u16()
    );
    let mut bytes = Vec::new();
    while let Some(chunk) = reply.chunk().await? {
        ensure!(
            bytes.len() + chunk.len()
                <= if pictures {
                    PICTURE_LIMIT
                } else {
                    RESPONSE_LIMIT
                },
            "Machine response too large"
        );
        bytes.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&bytes).map_err(|_| anyhow::anyhow!("Invalid machine response"))
}

type Reply = Response<Full<Bytes>>;

fn response(status: StatusCode, data: Vec<u8>) -> Reply {
    let mut reply = Response::new(Full::new(Bytes::from(data)));
    *reply.status_mut() = status;
    reply
        .headers_mut()
        .insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
    reply
        .headers_mut()
        .insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    reply
}

async fn route<F, Fut>(
    req: Request<Incoming>,
    token: &str,
    phones: Option<Arc<phones::Phones>>,
    handler: F,
) -> Reply
where
    F: Fn(Value) -> Fut + Send + 'static,
    Fut: Future<Output = Result<Value>> + Send,
{
    let reject = |code| response(code, Vec::new());
    let pictures = req.uri() == "/v1/pictures";
    let redeem = req.uri() == "/v1/pair" && phones.is_some();
    let stream = req.method() == Method::GET && req.uri().path() == "/v1/events";
    if (!stream && (req.method() != Method::POST || (req.uri() != "/v1" && !pictures && !redeem)))
        || req.headers().contains_key(ORIGIN)
    {
        return reject(StatusCode::NOT_FOUND);
    }
    let mut headers = req.headers().get_all(AUTHORIZATION).iter();
    let Some(auth) = headers.next().filter(|_| headers.next().is_none()) else {
        return reject(StatusCode::UNAUTHORIZED);
    };
    let owner = bool::from(auth.as_bytes().ct_eq(token.as_bytes()));
    let mut fingerprint = String::new();
    if !owner || redeem {
        let Some(key) = auth
            .to_str()
            .ok()
            .and_then(|s| s.strip_prefix("Bearer "))
            .filter(|key| validate_secret(key).is_ok())
        else {
            return reject(StatusCode::UNAUTHORIZED);
        };
        fingerprint = phones::digest(key);
        let Some(p) = phones.as_ref() else {
            return reject(StatusCode::UNAUTHORIZED);
        };
        if !p.authorizes(&fingerprint, redeem).await {
            return reject(StatusCode::UNAUTHORIZED);
        }
    }
    if stream {
        return stream::upgrade(req, handler);
    }
    if req
        .headers()
        .get(CONTENT_TYPE)
        .is_none_or(|v| v != "application/json")
    {
        return reject(StatusCode::UNSUPPORTED_MEDIA_TYPE);
    }
    let local_owner = owner
        && req
            .headers()
            .get("host")
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.parse::<SocketAddr>().ok())
            .is_some_and(|s| s.ip().is_loopback())
        && !req.headers().contains_key("x-forwarded-for")
        && !req.headers().contains_key("forwarded");
    let read = Limited::new(
        req.into_body(),
        if redeem {
            1024
        } else if pictures {
            PICTURE_LIMIT
        } else {
            REQUEST_LIMIT
        },
    )
    .collect();
    let data = match timeout(Duration::from_secs(if pictures { 30 } else { 10 }), read).await {
        Ok(Ok(data)) => data.to_bytes(),
        Ok(Err(_)) => return reject(StatusCode::PAYLOAD_TOO_LARGE),
        Err(_) => return reject(StatusCode::REQUEST_TIMEOUT),
    };
    let Ok(body) = serde_json::from_slice(&data) else {
        return reject(StatusCode::BAD_REQUEST);
    };
    drop(data);
    if pictures_op(&body) != pictures {
        return reject(StatusCode::BAD_REQUEST);
    }
    if redeem {
        let Some(p) = phones else {
            return reject(StatusCode::NOT_FOUND);
        };
        return match tokio::task::spawn_blocking(move || p.redeem(&fingerprint, &body)).await {
            Ok(Ok(true)) => response(StatusCode::OK, br#"{"paired":true}"#.to_vec()),
            Ok(Ok(false)) => reject(StatusCode::UNAUTHORIZED),
            _ => reject(StatusCode::BAD_REQUEST),
        };
    }
    if body["op"] == "phone_pair" {
        let Some(p) = phones.filter(|_| local_owner) else {
            return reject(StatusCode::FORBIDDEN);
        };
        return match tokio::task::spawn_blocking(move || p.control(&body)).await {
            Ok(Ok(reply)) => response(StatusCode::OK, reply.to_string().into_bytes()),
            _ => reject(StatusCode::BAD_REQUEST),
        };
    }
    // Never serialize an internal error. It could contain command output or credentials.
    match handler(body)
        .await
        .and_then(|v| Ok(serde_json::to_vec(&v)?))
    {
        Ok(bytes)
            if bytes.len()
                <= if pictures {
                    PICTURE_LIMIT
                } else {
                    RESPONSE_LIMIT
                } =>
        {
            response(StatusCode::OK, bytes)
        }
        _ => reject(StatusCode::INTERNAL_SERVER_ERROR),
    }
}

pub async fn serve<F, Fut>(addr: SocketAddr, secret: String, handler: F) -> Result<()>
where
    F: Fn(Value) -> Fut + Clone + Send + Sync + 'static,
    Fut: Future<Output = Result<Value>> + Send + 'static,
{
    ensure!(
        addr.ip().is_loopback(),
        "Machine API requires a loopback address"
    );
    validate_secret(&secret)?;
    listen(TcpListener::bind(addr).await?, secret, handler).await
}

pub async fn listen<F, Fut>(listener: TcpListener, secret: String, handler: F) -> Result<()>
where
    F: Fn(Value) -> Fut + Clone + Send + Sync + 'static,
    Fut: Future<Output = Result<Value>> + Send + 'static,
{
    listen_with(listener, secret, None, handler).await
}

/// Only the user-facing Session API accepts phones. Never share its device
/// credentials with the private gateway, scheduler or other local listeners.
pub async fn listen_sessions<F, Fut>(
    listener: TcpListener,
    secret: String,
    handler: F,
) -> Result<()>
where
    F: Fn(Value) -> Fut + Clone + Send + Sync + 'static,
    Fut: Future<Output = Result<Value>> + Send + 'static,
{
    let path = config::root()?.join("phones.sealed");
    // A damaged phone file must not prevent the owner or service starting.
    let phones = phones::Phones::load(path, &secret).ok().map(Arc::new);
    listen_with(listener, secret, phones, handler).await
}

async fn listen_with<F, Fut>(
    listener: TcpListener,
    secret: String,
    phones: Option<Arc<phones::Phones>>,
    handler: F,
) -> Result<()>
where
    F: Fn(Value) -> Fut + Clone + Send + Sync + 'static,
    Fut: Future<Output = Result<Value>> + Send + 'static,
{
    ensure!(listener.local_addr()?.ip().is_loopback());
    validate_secret(&secret)?;
    let auth: Arc<str> = format!("Bearer {secret}").into();
    let slots = Arc::new(Semaphore::new(32));
    loop {
        let permit = slots.clone().acquire_owned().await?;
        let (socket, _) = listener.accept().await?;
        let auth = auth.clone();
        let phones = phones.clone();
        let handler = handler.clone();
        tokio::spawn(async move {
            let _permit = permit;
            let service = service_fn(move |req| {
                let auth = auth.clone();
                let phones = phones.clone();
                let handler = handler.clone();
                async move { Ok::<_, Infallible>(route(req, &auth, phones, handler).await) }
            });
            let _ = http1::Builder::new()
                .timer(TokioTimer::new())
                .header_read_timeout(Duration::from_secs(15))
                .max_buf_size(16 * 1024)
                .serve_connection(TokioIo::new(socket), service)
                .with_upgrades()
                .await;
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn origins_are_local_or_private_tls_only() {
        for good in [
            "http://127.0.0.1:8420",
            "http://[::1]:8420/",
            "https://laptop.my-tailnet.ts.net",
            "https://pc.tail01.ts.net:8443/",
        ] {
            validate_url(good).unwrap();
        }
        for bad in [
            "http://localhost:8420",
            "http://127.1:8420",
            "http://10.1.2.3",
            "http://pc.example.ts.net",
            "https://pc.example.ts.net@attacker.example",
            "https://pc.example.ts.net.attacker.example",
            "https://pc.example.ts.net/pair",
            "https://pc.example.ts.net/a/..",
            "https://pc.example.ts.net/?key=123",
            "https://pc.example.ts.net/#key",
            "https://pc.example.ts.net:0",
            "https://ts.net",
            "https://example.ts.net",
            "http://127.0.0.1:8420@attacker.example",
        ] {
            assert!(validate_url(bad).is_err());
        }
    }

    #[tokio::test]
    async fn refuses_public_bind_and_invalid_keys() -> Result<()> {
        let echo = |v| async move { Ok(v) };
        assert!(
            serve("0.0.0.0:0".parse()?, "a".repeat(64), echo)
                .await
                .is_err()
        );
        assert!(
            serve("[::]:0".parse()?, "a".repeat(64), echo)
                .await
                .is_err()
        );
        for key in [
            "".to_string(),
            "a".repeat(63),
            "X".repeat(64),
            "f".repeat(65),
        ] {
            assert!(serve("127.0.0.1:0".parse()?, key, echo).await.is_err());
        }
        Ok(())
    }

    #[tokio::test]
    async fn picture_envelope_is_authenticated_and_ordinary_requests_keep_their_limit() -> Result<()>
    {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let url = format!("http://{}", listener.local_addr()?);
        let key = "a".repeat(64);
        let task = tokio::spawn(listen(listener, key.clone(), |v| async move { Ok(v) }));
        let body = json!({"op":"send_images","images":[{"data":"a".repeat(REQUEST_LIMIT+100)}]});
        assert!(request(&url, &"b".repeat(64), body.clone()).await.is_err());
        assert_eq!(request(&url, &key, body.clone()).await?, body);
        let raw = Client::builder().no_proxy().build()?;
        assert_eq!(
            raw.post(format!("{url}/v1/pictures"))
                .bearer_auth(&key)
                .json(&json!({"op":"send"}))
                .send()
                .await?
                .status(),
            StatusCode::BAD_REQUEST
        );
        task.abort();
        Ok(())
    }

    #[tokio::test]
    async fn loopback_rejects_unauthorized_and_browser_requests_before_dispatch() -> Result<()> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let url = format!("http://{}", listener.local_addr()?);
        let key = "a".repeat(64);
        let calls = Arc::new(AtomicUsize::new(0));
        let count = calls.clone();
        let task = tokio::spawn(listen(listener, key.clone(), move |v| {
            count.fetch_add(1, Ordering::Relaxed);
            async move {
                ensure!(v != Value::Null, "sensitive diagnostic");
                Ok(v)
            }
        }));
        let raw = Client::builder().no_proxy().build()?;
        let post = || {
            raw.post(format!("{url}/v1"))
                .header(CONTENT_TYPE, "application/json")
        };
        assert_eq!(post().send().await?.status(), StatusCode::UNAUTHORIZED);
        assert!(request(&url, &"b".repeat(64), json!({})).await.is_err());
        assert_eq!(
            post()
                .bearer_auth(&key)
                .header(ORIGIN, "https://site.example")
                .send()
                .await?
                .status(),
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            post().bearer_auth(&key).body("bad").send().await?.status(),
            StatusCode::BAD_REQUEST
        );
        assert_eq!(
            post()
                .bearer_auth(&key)
                .body("x".repeat(REQUEST_LIMIT + 1))
                .send()
                .await?
                .status(),
            StatusCode::PAYLOAD_TOO_LARGE
        );
        assert_eq!(calls.load(Ordering::Relaxed), 0);
        let body = json!({"prompt":"test 🎧"});
        assert_eq!(request(&url, &key, body.clone()).await?, body);
        assert_eq!(calls.load(Ordering::Relaxed), 1);
        let error = post().bearer_auth(&key).json(&Value::Null).send().await?;
        assert_eq!(error.status(), StatusCode::INTERNAL_SERVER_ERROR);
        assert!(error.bytes().await?.is_empty());
        task.abort();
        Ok(())
    }
}
