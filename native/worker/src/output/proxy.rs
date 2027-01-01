// A listener belongs to one phone, one thread and one fixed loopback origin.
use super::*;
use http_body_util::{BodyExt, Full, combinators::UnsyncBoxBody};
use hyper::{
    Request, Response,
    body::{Bytes, Incoming},
    header::*,
    service::service_fn,
};
use hyper_util::rt::TokioIo;
use regex::Regex;
use std::{convert::Infallible, net::Ipv4Addr, path::Path, sync::LazyLock};
use tokio::net::{TcpListener, TcpStream};

type Body = UnsyncBoxBody<Bytes, hyper::Error>;
type Reply = Response<Body>;
fn simple(status: u16, text: impl Into<Bytes>) -> Reply {
    Response::builder()
        .status(status)
        .body(
            Full::new(text.into())
                .map_err(|e| match e {})
                .boxed_unsync(),
        )
        .unwrap()
}

static LOCAL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"(?i)\b(http|ws)://(localhost|127\.0\.0\.1):([0-9]{1,5})(?:[/?#][^\s"'<>\x60)\\]*)?"#,
    )
    .unwrap()
});
pub(super) fn targets(text: &str) -> Vec<reqwest::Url> {
    let mut out = vec![];
    for m in LOCAL.find_iter(text) {
        let rest = &text[m.end()..];
        if rest.starts_with(|c: char| c.is_ascii_alphanumeric() || "@-_".contains(c))
            || rest
                .strip_prefix('.')
                .is_some_and(|tail| tail.starts_with(|c: char| c.is_ascii_alphanumeric()))
        {
            continue;
        }
        let Ok(url) = reqwest::Url::parse(m.as_str().trim_end_matches(['.', ',', ';'])) else {
            continue;
        };
        if url.port_or_known_default() == Some(0) || out.iter().any(|u: &reqwest::Url| u == &url) {
            continue;
        }
        out.push(url);
    }
    out
}

pub async fn offer(app: &App, tid: &str, root: &Path, text: &str) -> Result<()> {
    if !app.store.file.with_file_name("phone.id").is_file() {
        return Ok(());
    }
    let mut buttons = vec![];
    for url in targets(text).into_iter().filter(|u| u.scheme() == "http") {
        buttons.push(files::button(
            app,
            tid,
            root,
            Path::new(url.as_str()),
            "server",
            &format!(
                "Open on phone · localhost:{}",
                url.port_or_known_default().unwrap()
            ),
            "",
        )?);
        if buttons.len() == 5 {
            break;
        }
    }
    if !buttons.is_empty() {
        app.api.check(&app.store, tid).await?;
        app.api.api(Method::POST,&format!("channels/{tid}/messages"),json!({"content":"Share a local server with your paired phone for 1 hour. Only open servers you trust.","flags":4100,"allowed_mentions":{"parse":[]},"components":[{"type":1,"components":buttons}]})).await?;
    }
    Ok(())
}

pub async fn pages(path: &Path) -> Vec<u16> {
    let Ok(text) = tokio::fs::read_to_string(path).await else {
        return vec![];
    };
    let mut ports = vec![];
    for url in targets(&text) {
        if let Some(port) = url.port_or_known_default()
            && !ports.contains(&port)
        {
            ports.push(port)
        }
    }
    ports
}

fn rewrite(text: &str, host: &str, port: u16) -> String {
    LOCAL
        .replace_all(text, |c: &regex::Captures| {
            if c[3].parse::<u16>() == Ok(port) {
                let tail = &c[0][c.get(3).unwrap().end() - c.get(0).unwrap().start()..];
                format!("{}://{host}{tail}", &c[1])
            } else {
                c[0].to_owned()
            }
        })
        .into_owned()
}
async fn prepare_page(
    db: &Path,
    tid: &str,
    root: &str,
    host: &str,
    port: u16,
    page: Option<&Path>,
) -> Result<Option<(String, PathBuf, reqwest::Url)>> {
    let page = if let Some(path) = page {
        let text = tokio::fs::read_to_string(path).await?;
        let assets = if tid.is_empty() {
            preview::remote(path, Ipv4Addr::LOCALHOST, vec![Ipv4Addr::LOCALHOST]).await?
        } else {
            preview::listen(db, Some((tid, Path::new(root))), path, None).await?
        };
        Some((
            rewrite(&text, host, port),
            path.to_owned(),
            reqwest::Url::parse(&assets)?,
        ))
    } else {
        None
    };
    Ok(page)
}
struct Site {
    db: PathBuf,
    tid: String,
    root: String,
    pin: String,
    host: String,
    key: String,
    cookie: String,
    port: u16,
    upstream_host: String,
    start: String,
    page: Option<(String, PathBuf, reqwest::Url)>,
}
pub async fn open(
    app: &App,
    tid: &str,
    root: String,
    target: &str,
    page: Option<&Path>,
) -> Result<String> {
    let Some((ip, peer, pin)) = phone::endpoint(&app.store).await else {
        return Ok("Connect your paired phone to Tailscale and try again.".into());
    };
    let url = reqwest::Url::parse(target)?;
    ensure!(
        matches!(url.host_str(), Some("localhost" | "127.0.0.1"))
            && url.username().is_empty()
            && url.password().is_none()
    );
    ensure!(url.scheme() == "http");
    let port = url.port_or_known_default().context("port")?;
    let (listener, host, relay) = relay::bind(ip).await?;
    let db = app.store.file.clone();
    let page = prepare_page(&db, tid, &root, &host, port, page).await?;
    let site = Site {
        db,
        tid: tid.into(),
        root,
        pin,
        key: files::token()?,
        cookie: format!("nw{}={}", listener.local_addr()?.port(), files::token()?),
        host,
        port,
        upstream_host: url.host_str().context("host")?.to_owned(),
        start: url.as_str()[url.origin().ascii_serialization().len()..].to_string(),
        page,
    };
    let link = serve(listener, vec![peer], site, relay);
    Ok(format!(
        "[Open on phone]({link}) · localhost:{port} · 1 hour"
    ))
}

pub(super) async fn remote(
    ip: Ipv4Addr,
    peers: Vec<Ipv4Addr>,
    url: &reqwest::Url,
    page: Option<&Path>,
) -> Result<String> {
    ensure!(
        url.scheme() == "http"
            && matches!(url.host_str(), Some("localhost" | "127.0.0.1"))
            && url.username().is_empty()
            && url.password().is_none()
    );
    let port = url.port().context("explicit port")?;
    ensure!(port != 0 && port != 8420);
    let (listener, host, relay) = relay::bind(ip).await?;
    let page = prepare_page(Path::new(""), "", "", &host, port, page).await?;
    let site = Site {
        db: PathBuf::new(),
        tid: String::new(),
        root: String::new(),
        pin: String::new(),
        host,
        port,
        page,
        key: files::token()?,
        cookie: format!("nw{}={}", listener.local_addr()?.port(), files::token()?),
        upstream_host: url.host_str().context("host")?.to_owned(),
        start: url.as_str()[url.origin().ascii_serialization().len()..].to_string(),
    };
    Ok(serve(listener, peers, site, relay))
}

fn serve(
    listener: TcpListener,
    peers: Vec<Ipv4Addr>,
    site: Site,
    relay: Option<relay::Relay>,
) -> String {
    let link = format!("http://{}/_nightwire/{}", site.host, site.key);
    let site = Arc::new(site);
    tokio::spawn(async move {
        let mut connections = tokio::task::JoinSet::new();
        let end = tokio::time::sleep(Duration::from_secs(3600));
        tokio::pin!(end);
        let mut check = tokio::time::interval(Duration::from_secs(3));
        loop {
            tokio::select! {
                _=&mut end=>break,
                _=connections.join_next(),if !connections.is_empty()=>{},
                _=check.tick()=>if !site.valid(){break},
                accepted=listener.accept()=>{
                    let Ok((mut socket,_))=accepted else{break};
                    let forwarded=relay.is_some();
                    let peers=peers.clone();
                    let site=site.clone();
                    connections.spawn(async move{
                        if !relay::allowed(&mut socket,&peers,forwarded).await{return}
                        let svc=service_fn(move|req|{
                            let site=site.clone();
                            async move{
                                let mut response=site.route(req).await.unwrap_or_else(|_|simple(502,"Local server unavailable"));
                                response.headers_mut().insert(X_FRAME_OPTIONS,HeaderValue::from_static("DENY"));
                                response.headers_mut().insert(REFERRER_POLICY,HeaderValue::from_static("no-referrer"));
                                response.headers_mut().insert(CACHE_CONTROL,HeaderValue::from_static("no-store"));
                                Ok::<_,Infallible>(response)
                            }
                        });
                        let _=hyper::server::conn::http1::Builder::new().serve_connection(TokioIo::new(socket),svc).with_upgrades().await;
                    });
                }
            }
        }
    });
    link
}

impl Site {
    fn valid(&self) -> bool {
        if self.tid.is_empty() && self.db.as_os_str().is_empty() {
            return true;
        }
        fs::read_to_string(self.db.with_file_name("phone.id"))
            .ok()
            .as_ref()
            == Some(&self.pin)
            && rusqlite::Connection::open_with_flags(
                &self.db,
                rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
            )
            .and_then(|db| {
                db.query_row("SELECT cwd FROM threads WHERE id=?", [&self.tid], |r| {
                    r.get::<_, String>(0)
                })
            })
            .is_ok_and(|cwd| cwd == self.root)
    }
    async fn route(self: &Arc<Self>, mut req: Request<Incoming>) -> Result<Reply> {
        let h = req.headers();
        if !self.valid()
            || h.get(HOST).is_none_or(|v| v != self.host.as_str())
            || req.uri().authority().is_some()
            || req.method() == Method::CONNECT
        {
            return Ok(simple(403, "Preview unavailable"));
        }
        if req.method() == Method::GET && req.uri().path() == format!("/_nightwire/{}", self.key) {
            let mut res = simple(303, "");
            res.headers_mut().insert(
                LOCATION,
                format!("http://{}{}", self.host, self.start).parse()?,
            );
            res.headers_mut().insert(
                SET_COOKIE,
                format!(
                    "{}; Path=/; Max-Age=3600; HttpOnly; SameSite=Lax",
                    self.cookie
                )
                .parse()?,
            );
            return Ok(res);
        }
        let origin = format!("http://{}", self.host);
        let ws = h
            .get(UPGRADE)
            .is_some_and(|v| v.as_bytes().eq_ignore_ascii_case(b"websocket"));
        if !h
            .get_all(COOKIE)
            .iter()
            .filter_map(|v| v.to_str().ok())
            .flat_map(|v| v.split(';'))
            .any(|c| c.trim() == self.cookie)
            || h.get(ORIGIN).map_or(
                ws || !matches!(*req.method(), Method::GET | Method::HEAD),
                |v| v != origin.as_str(),
            )
            || h.get("sec-fetch-site").is_some_and(|v| {
                v == "same-site"
                    || v == "cross-site" && h.get("sec-fetch-mode").is_none_or(|m| m != "navigate")
            })
        {
            return Ok(simple(403, "Open the paired preview link again"));
        }
        let mut port = self.port;
        let mut host = format!("{}:{port}", self.upstream_host);
        if let Some((html, path, assets)) = &self.page
            && matches!(*req.method(), Method::GET | Method::HEAD)
        {
            let name = req.uri().path().strip_prefix('/').context("path")?;
            if name.is_empty() {
                let mut res = simple(200, html.clone());
                res.headers_mut().insert(
                    CONTENT_TYPE,
                    HeaderValue::from_static("text/html; charset=utf-8"),
                );
                return Ok(res);
            }
            if let Some(asset) = preview::asset(path.parent().context("folder")?, name)
                && files::regular(&asset, false)
            {
                port = assets.port().context("asset port")?;
                host = format!("127.0.0.1:{port}");
                *req.uri_mut() = format!("{}{name}", assets.path()).parse()?;
            }
        }
        let h = req.headers_mut();
        for key in [
            COOKIE,
            REFERER,
            PROXY_AUTHORIZATION,
            CONNECTION,
            UPGRADE,
            TRANSFER_ENCODING,
            HeaderName::from_static("proxy-connection"),
        ] {
            h.remove(key);
        }
        h.insert(HOST, host.parse()?);
        if h.contains_key(ORIGIN) {
            h.insert(ORIGIN, format!("http://{host}").parse()?);
        }
        if ws {
            h.insert(CONNECTION, HeaderValue::from_static("Upgrade"));
            h.insert(UPGRADE, HeaderValue::from_static("websocket"));
        }
        let upgrade = ws.then(|| hyper::upgrade::on(&mut req));
        let socket = match TcpStream::connect((Ipv4Addr::LOCALHOST, port)).await {
            Ok(socket) => socket,
            Err(_) if port == self.port => {
                TcpStream::connect((std::net::Ipv6Addr::LOCALHOST, port)).await?
            }
            Err(e) => return Err(e.into()),
        };
        let (mut sender, conn) =
            hyper::client::conn::http1::handshake(TokioIo::new(socket)).await?;
        tokio::spawn(conn.with_upgrades());
        let mut res = sender.send_request(req).await?;
        if res.status() == 101 {
            let client = upgrade.context("unexpected upgrade")?;
            let upstream = hyper::upgrade::on(&mut res);
            let weak = Arc::downgrade(self);
            tokio::spawn(async move {
                if let Ok((a, b)) = tokio::try_join!(client, upstream) {
                    let (mut a, mut b) = (TokioIo::new(a), TokioIo::new(b));
                    let revoked = async {
                        while weak.strong_count() > 0 {
                            tokio::time::sleep(Duration::from_secs(1)).await;
                        }
                    };
                    tokio::select! {_=tokio::io::copy_bidirectional(&mut a,&mut b)=>{},_=revoked=>{}}
                }
            });
        }
        let h = res.headers_mut();
        for key in [
            SET_COOKIE,
            ACCESS_CONTROL_ALLOW_ORIGIN,
            ACCESS_CONTROL_ALLOW_CREDENTIALS,
            TRANSFER_ENCODING,
        ] {
            h.remove(key);
        }
        if let Some(loc) = h.get(LOCATION).and_then(|v| v.to_str().ok())
            && let Ok(url) = reqwest::Url::parse(loc)
            && url.scheme() == "http"
            && matches!(url.host_str(), Some("localhost" | "127.0.0.1"))
            && url.port_or_known_default() == Some(self.port)
        {
            let rewritten = format!(
                "{origin}{}",
                &url.as_str()[url.origin().ascii_serialization().len()..]
            );
            h.insert(LOCATION, rewritten.parse()?);
        }
        Ok(res.map(BodyExt::boxed_unsync))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[test]
    fn detection_and_rewriting_are_port_specific() {
        let text = r#"[demo](http://localhost:3000/a?b=c#d) fetch("http://127.0.0.1:8000/api") ws://localhost:8000/chat"#;
        assert_eq!(targets(text).len(), 3);
        assert!(
            targets("http://localhost:8888@elsewhere http://127.0.0.10:90 http://localhost:123456")
                .is_empty()
        );
        let result = rewrite(text, "100.64.0.5:321", 8000);
        assert!(result.contains("http://100.64.0.5:321/api"));
        assert!(result.contains("ws://100.64.0.5:321/chat"));
        assert!(result.contains("http://localhost:3000/a?b=c#d"));
    }

    async fn fixture(dir: &Path, port: u16, page: Option<&Path>) -> Result<(String, String)> {
        let ip = Ipv4Addr::LOCALHOST;
        let db = dir.join("sessions.sqlite");
        rusqlite::Connection::open(&db)?.execute_batch(
            "CREATE TABLE threads(id TEXT,cwd TEXT); INSERT INTO threads VALUES('t','folder')",
        )?;
        fs::write(dir.join("phone.id"), "pair")?;
        let listener = TcpListener::bind((ip, 0)).await?;
        let host = listener.local_addr()?.to_string();
        let page = prepare_page(&db, "t", "folder", &host, port, page).await?;
        let site = Site {
            db,
            tid: "t".into(),
            root: "folder".into(),
            pin: "pair".into(),
            host: host.clone(),
            key: files::token()?,
            cookie: "nw=ok".into(),
            port,
            upstream_host: "127.0.0.1".into(),
            start: "/studio?test=1".into(),
            page,
        };
        Ok((
            format!("http://{host}"),
            serve(listener, vec![ip], site, None),
        ))
    }

    #[tokio::test]
    async fn html_video_and_backend_share_one_phone_origin() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let page = tmp.path().join("studio.html");
        let upstream = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
        let port = upstream.local_addr()?.port();
        fs::write(&page, format!("fetch('http://localhost:{port}/api/data')"))?;
        fs::write(tmp.path().join("clip.mp4"), "012345")?;
        assert_eq!(pages(&page).await, vec![port]);
        let (origin, _) = fixture(tmp.path(), port, Some(&page)).await?;
        let client = reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(5))
            .build()?;
        let get = |path: &str| {
            client
                .get(format!("{origin}{path}"))
                .header(COOKIE, "nw=ok")
        };
        assert_eq!(
            get("/").send().await?.text().await?,
            format!("fetch('{origin}/api/data')")
        );
        let video = get("/clip.mp4").header(RANGE, "bytes=2-4").send().await?;
        assert_eq!(video.status(), 206);
        assert_eq!(video.text().await?, "234");
        let backend = tokio::spawn(async move {
            let (mut s, _) = upstream.accept().await.unwrap();
            let mut buf = [0; 4096];
            let n = s.read(&mut buf).await.unwrap();
            assert!(buf[..n].starts_with(b"GET /api/data "));
            s.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nOK")
                .await
                .unwrap();
        });
        assert_eq!(get("/api/data").send().await?.text().await?, "OK");
        backend.await?;
        Ok(())
    }

    #[tokio::test]
    async fn paired_http_round_trip() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let upstream = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
        let (origin, url) = fixture(tmp.path(), upstream.local_addr()?.port(), None).await?;
        let client = reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(5))
            .redirect(reqwest::redirect::Policy::none())
            .build()?;
        let boot = client.get(url).send().await?;
        assert_eq!(boot.status(), 303);
        assert_eq!(boot.headers()[LOCATION], format!("{origin}/studio?test=1"));
        assert!(boot.headers()[SET_COOKIE].to_str()?.starts_with("nw=ok;"));
        let path = format!("{origin}/api/save?q=42");
        assert_eq!(client.get(&path).send().await?.status(), 403);
        assert_eq!(
            client
                .post(&path)
                .header(COOKIE, "nw=ok")
                .header(ORIGIN, "https://other.invalid")
                .send()
                .await?
                .status(),
            403
        );
        let task = tokio::spawn(async move {
            let (s, _) = upstream.accept().await.unwrap();
            hyper::server::conn::http1::Builder::new()
                .serve_connection(
                    TokioIo::new(s),
                    service_fn(|req: Request<Incoming>| async move {
                        assert_eq!(req.uri(), "/api/save?q=42");
                        let host = req.headers()[HOST].to_str().unwrap();
                        assert!(host.starts_with("127.0.0.1:"));
                        assert_eq!(req.headers()[ORIGIN], format!("http://{host}"));
                        assert_eq!(req.method(), Method::POST);
                        assert_eq!(req.headers()[RANGE], "bytes=1-2");
                        assert!(!req.headers().contains_key(COOKIE));
                        assert_eq!(req.collect().await.unwrap().to_bytes(), "payload");
                        let mut res = simple(206, "12");
                        res.headers_mut()
                            .insert(SET_COOKIE, HeaderValue::from_static("other=123"));
                        res.headers_mut()
                            .insert(CONTENT_RANGE, HeaderValue::from_static("bytes 1-2/10"));
                        Ok::<_, Infallible>(res)
                    }),
                )
                .await
                .unwrap();
        });
        let res = client
            .post(&path)
            .header(COOKIE, "nw=ok")
            .header(ORIGIN, &origin)
            .header(RANGE, "bytes=1-2")
            .body("payload")
            .send()
            .await?;
        assert_eq!(res.status(), 206);
        assert_eq!(res.headers()[CONTENT_RANGE], "bytes 1-2/10");
        assert!(!res.headers().contains_key(SET_COOKIE));
        assert_eq!(res.text().await?, "12");
        task.await?;
        fs::remove_file(tmp.path().join("phone.id"))?;
        assert_eq!(
            client
                .get(path)
                .header(COOKIE, "nw=ok")
                .send()
                .await?
                .status(),
            403
        );
        Ok(())
    }

    #[tokio::test]
    async fn websocket_upgrade_forwards_both_directions() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let upstream = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
        let (origin, _) = fixture(tmp.path(), upstream.local_addr()?.port(), None).await?;
        async fn headers(s: &mut TcpStream) -> Result<String> {
            let mut buf = vec![];
            while !buf.ends_with(b"\r\n\r\n") {
                buf.push(s.read_u8().await?);
            }
            Ok(String::from_utf8(buf)?)
        }
        tokio::time::timeout(Duration::from_secs(5),async{
        let host=&origin[7..];
        let mut client=TcpStream::connect(host).await?;
        client.write_all(format!("GET /ws HTTP/1.1\r\nHost: {host}\r\nOrigin: {origin}\r\nCookie: nw=ok\r\nConnection: Upgrade\r\nUpgrade: websocket\r\n\r\n").as_bytes()).await?;
        let (mut server,_)=upstream.accept().await?;
        assert!(headers(&mut server).await?.starts_with("GET /ws "));
        server.write_all(b"HTTP/1.1 101 Switching Protocols\r\nConnection: Upgrade\r\nUpgrade: websocket\r\n\r\n").await?;
        assert!(headers(&mut client).await?.starts_with("HTTP/1.1 101"));
        client.write_u8(71).await?;
        assert_eq!(server.read_u8().await?,71);
        server.write_u8(72).await?;
        assert_eq!(client.read_u8().await?,72);
        Ok::<_,anyhow::Error>(())
    }).await??;
        Ok(())
    }
}
