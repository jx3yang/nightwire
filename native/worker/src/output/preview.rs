//! One-hour, thread-scoped HTML previews with streaming media ranges.
use super::*;
use std::{
    io::SeekFrom,
    path::{Component, Path},
};
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt};
use tokio::net::TcpStream;

pub(super) fn asset(dir: &Path, name: &str) -> Option<PathBuf> {
    let name = percent_encoding::percent_decode_str(name)
        .decode_utf8()
        .ok()?;
    let rel = Path::new(name.as_ref());
    if name.contains([':', '\\'])
        || name.split('/').any(|s| s.starts_with('.') || s.is_empty())
        || !rel.components().all(|c| matches!(c, Component::Normal(_)))
    {
        return None;
    }
    let path = dir.join(rel);
    mime(&files::extension(&path))?;
    Some(path)
}

fn mime(ext: &str) -> Option<&'static str> {
    Some(match ext {
        "css" => "text/css",
        "js" => "application/javascript",
        "svg" => "image/svg+xml",
        "woff" => "font/woff",
        "woff2" => "font/woff2",
        "ico" => "image/x-icon",
        "vtt" => "text/vtt",
        "png" => "image/png",
        "jpeg" | "jpg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "avif" => "image/avif",
        "mp4" | "m4v" => "video/mp4",
        "webm" => "video/webm",
        "mov" => "video/quicktime",
        "mkv" => "video/x-matroska",
        "mp3" => "audio/mpeg",
        "m4a" => "audio/mp4",
        "wav" => "audio/wav",
        "opus" | "ogg" => "audio/ogg",
        "flac" => "audio/flac",
        "aac" => "audio/aac",
        _ => return None,
    })
}
fn range(value: &str, size: u64) -> Option<(u64, u64)> {
    let (a, b) = value.strip_prefix("bytes=")?.split_once('-')?;
    let (lo, hi) = if a.is_empty() {
        (size.saturating_sub(b.parse().ok()?), size)
    } else {
        (
            a.parse().ok()?,
            if b.is_empty() {
                size
            } else {
                (b.parse::<u64>().ok()?.saturating_add(1)).min(size)
            },
        )
    };
    (lo < hi).then_some((lo, hi))
}

struct Page {
    remote: bool,
    host: String,
    key: String,
    db: PathBuf,
    scope: Option<(String, PathBuf)>,
    path: PathBuf,
    pin: Option<String>,
}
impl Page {
    async fn serve(&self, stream: &mut TcpStream) -> Result<()> {
        let mut buf = [0; 16384];
        let mut n = 0;
        while !buf[..n].windows(4).any(|s| s == b"\r\n\r\n") {
            let len = stream.read(&mut buf[n..]).await?;
            ensure!(len > 0);
            n += len;
        }
        let mut lines = std::str::from_utf8(&buf[..n])?.lines();
        let mut head = lines.next().context("request")?.split_whitespace();
        let method = head.next().context("method")?;
        ensure!(matches!(method, "GET" | "HEAD"));
        let target = head.next().context("uri")?.split('?').next().unwrap();
        let name = target.strip_prefix(&self.key).context("key")?;
        let mut host = None;
        let mut requested = None;
        for h in lines.take_while(|l| !l.is_empty()) {
            if let Some((key, value)) = h.split_once(':') {
                if key.eq_ignore_ascii_case("host") {
                    host = Some(value.trim());
                }
                if key.eq_ignore_ascii_case("range") {
                    requested = Some(value.trim());
                }
            }
        }
        ensure!(host == Some(self.host.as_str()));
        if let Some(pin) = &self.pin {
            ensure!(fs::read_to_string(self.db.with_file_name("phone.id"))? == *pin);
        }
        let path = if name.is_empty() {
            self.path.clone()
        } else {
            ensure!(matches!(
                files::extension(&self.path).as_str(),
                "htm" | "html"
            ));
            asset(self.path.parent().context("parent")?, name).context("asset")?
        };
        if let Some((tid, root)) = &self.scope {
            let db = rusqlite::Connection::open_with_flags(
                &self.db,
                rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
            )?;
            ensure!(
                db.query_row("SELECT cwd FROM threads WHERE id=?", [tid], |r| {
                    r.get::<_, String>(0)
                })? == root.to_string_lossy()
            );
        } else if !self.remote {
            ensure!(name.is_empty() && self.path == self.db.with_file_name("dashboard.html"));
        }
        ensure!(files::regular(&path, false));
        let mut file = tokio::fs::File::open(&path).await?;
        let size = file.metadata().await?.len();
        let (status, lo, hi, r) = if let Some(spec) = requested {
            let Some((a, b)) = range(spec, size) else {
                stream.write_all(format!("HTTP/1.1 416 Range Not Satisfiable\r\nContent-Range: bytes */{size}\r\nConnection: close\r\n\r\n").as_bytes()).await?;
                return Ok(());
            };
            (
                "206 Partial Content",
                a,
                b,
                format!("Content-Range: bytes {a}-{}/{size}\r\n", b - 1),
            )
        } else {
            ("200 OK", 0, size, String::new())
        };
        let content = if name.is_empty() {
            match files::extension(&path).as_str() {
                "html" | "htm" => "text/html; charset=utf-8",
                "pdf" => "application/pdf",
                "txt" | "md" => "text/plain; charset=utf-8",
                ext => mime(ext).unwrap_or("application/octet-stream"),
            }
        } else {
            mime(&files::extension(&path)).context("mime")?
        };
        let download = if name.is_empty()
            && self.remote
            && !matches!(files::extension(&path).as_str(), "html" | "htm")
        {
            let filename = path.file_name().context("name")?.to_string_lossy();
            format!(
                "Content-Disposition: {}; filename*=UTF-8''{}\r\n",
                if content == "application/octet-stream" {
                    "attachment"
                } else {
                    "inline"
                },
                percent_encoding::utf8_percent_encode(
                    &filename,
                    percent_encoding::NON_ALPHANUMERIC
                )
            )
        } else {
            String::new()
        };
        let headers = format!(
            "HTTP/1.1 {status}\r\nContent-Type: {content}\r\nContent-Length: {}\r\n{download}{r}Accept-Ranges: bytes\r\nCache-Control: no-store\r\nReferrer-Policy: no-referrer\r\nX-Content-Type-Options: nosniff\r\nContent-Security-Policy: sandbox allow-scripts; default-src 'none'; base-uri 'none'; frame-ancestors 'none'; script-src 'self' 'unsafe-inline'; style-src 'self' 'unsafe-inline'; img-src 'self' data:; font-src 'self' data:; media-src 'self' data: blob:\r\nConnection: close\r\n\r\n",
            hi - lo
        );
        stream.write_all(headers.as_bytes()).await?;
        if method == "GET" {
            file.seek(SeekFrom::Start(lo)).await?;
            tokio::io::copy(&mut file.take(hi - lo), stream).await?;
        }
        Ok(())
    }
}

pub async fn link(app: &App, tid: &str, root: &Path, path: &Path, anchor: &str) -> Result<String> {
    let scope = Some((tid, root));
    let local = listen(&app.store.file, scope, path, None).await?;
    let mut links = format!("[Quick preview]({local}{anchor})");
    if let Some(peer) = phone::endpoint(&app.store).await
        && let Ok(url) = listen(&app.store.file, scope, path, Some(peer)).await
    {
        links.push_str(&format!(" · [Open on phone]({url}{anchor})"));
    }
    Ok(links)
}

pub async fn mobile_dashboard(app: &App) -> String {
    let db = &app.store.file;
    let path = db.with_file_name("dashboard.html");
    if files::regular(&path, false)
        && let Some(peer) = phone::endpoint(&app.store).await
        && let Ok(url) = listen(db, None, &path, Some(peer)).await
    {
        return format!("\n[Open dashboard on phone]({url}) · 1h");
    }
    String::new()
}

use std::net::Ipv4Addr;
pub(super) async fn listen(
    db: &Path,
    scope: Option<(&str, &Path)>,
    path: &Path,
    phone: Option<(Ipv4Addr, Ipv4Addr, String)>,
) -> Result<String> {
    let ip = phone.as_ref().map_or(Ipv4Addr::LOCALHOST, |p| p.0);
    let peers = phone.as_ref().map(|p| vec![p.1]);
    launch(db, scope, path, ip, peers, phone.map(|p| p.2), false).await
}
pub(super) async fn remote(path: &Path, ip: Ipv4Addr, peers: Vec<Ipv4Addr>) -> Result<String> {
    launch(Path::new(""), None, path, ip, Some(peers), None, true).await
}
async fn launch(
    db: &Path,
    scope: Option<(&str, &Path)>,
    path: &Path,
    ip: Ipv4Addr,
    peers: Option<Vec<Ipv4Addr>>,
    pin: Option<String>,
    remote: bool,
) -> Result<String> {
    let (server, host, relay) = relay::bind(ip).await?;
    let key = format!("/{}/", files::token()?);
    let url = format!("http://{host}{key}");
    let page = Arc::new(Page {
        host,
        key,
        scope: scope.map(|(t, r)| (t.to_owned(), r.to_owned())),
        db: db.to_owned(),
        pin,
        remote,
        path: path.to_owned(),
    });
    tokio::spawn(async move {
        let _ = tokio::time::timeout(Duration::from_secs(3600), async {
            while let Ok((mut stream, _)) = server.accept().await {
                let page = page.clone();
                let forwarded = relay.is_some();
                let peers = peers.clone();
                tokio::spawn(async move {
                    if let Some(peers) = peers
                        && !relay::allowed(&mut stream, &peers, forwarded).await
                    {
                        return;
                    }
                    if let Ok(Err(_)) =
                        tokio::time::timeout(Duration::from_secs(120), page.serve(&mut stream))
                            .await
                    {
                        let _ = stream
                            .write_all(b"HTTP/1.1 404 Not Found\r\nConnection: close\r\n\r\n")
                            .await;
                    }
                });
            }
        })
        .await;
    });
    Ok(url)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn remote_file_download_is_scoped_to_one_file() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let file = dir.path().join("sample.txt");
        fs::write(&file, b"abc")?;
        fs::write(dir.path().join("other.png"), b"private")?;
        let ip = Ipv4Addr::LOCALHOST;
        let url = remote(&file, ip, vec![ip]).await?;
        let client = reqwest::Client::builder().no_proxy().build()?;
        let r = client.get(&url).send().await?;
        assert!(
            r.headers()["content-disposition"]
                .to_str()?
                .contains("filename")
        );
        assert_eq!(r.text().await?, "abc");
        assert!(
            !client
                .get(format!("{url}other.png"))
                .send()
                .await
                .is_ok_and(|r| r.status().is_success())
        );
        Ok(())
    }
    #[tokio::test]
    async fn phone_preview_ranges_and_revocation() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let dir = tmp.path();
        let db = dir.join("sessions.sqlite");
        let page = dir.join("index.html");
        let dashboard = dir.join("dashboard.html");
        fs::write(&page, "studio")?;
        fs::write(&dashboard, "stats")?;
        fs::write(dir.join("clip.mp4"), "012345")?;
        fs::write(dir.join("phone.id"), "test")?;
        let conn = rusqlite::Connection::open(&db)?;
        conn.execute_batch("CREATE TABLE threads (id TEXT,cwd TEXT);")?;
        conn.execute(
            "INSERT INTO threads VALUES ('1',?)",
            [dir.to_string_lossy()],
        )?;
        let local = Ipv4Addr::LOCALHOST;
        let phone = Some((local, local, String::from("test")));
        let url = listen(&db, Some(("1", dir)), &page, phone.clone()).await?;
        let client = reqwest::Client::builder().no_proxy().build()?;
        assert_eq!(client.get(&url).send().await?.text().await?, "studio");
        let video = client
            .get(format!("{url}clip.mp4"))
            .header("Range", "bytes=1-3")
            .send()
            .await?;
        assert_eq!(video.status(), 206);
        assert_eq!(video.text().await?, "123");
        let dash = listen(&db, None, &dashboard, phone).await?;
        assert_eq!(client.get(&dash).send().await?.text().await?, "stats");
        assert_eq!(
            client.get(format!("{dash}clip.mp4")).send().await?.status(),
            404
        );
        let blocked = listen(
            &db,
            None,
            &dashboard,
            Some((local, Ipv4Addr::new(127, 0, 0, 2), "test".into())),
        )
        .await?;
        assert!(client.get(blocked).send().await.is_err());
        fs::remove_file(dir.join("phone.id"))?;
        assert_eq!(client.get(url).send().await?.status(), 404);
        Ok(())
    }
    #[test]
    fn preview_confines_assets() {
        for sample in [
            "../video.mp4",
            "%2e%2e/x.js",
            ".key",
            "//outside/a.jpg",
            "C:/x.mp4",
            "a%5c..%5cb.css",
            "a.html",
        ] {
            assert!(asset(Path::new("x"), sample).is_none());
        }
        assert!(asset(Path::new("x"), "media/a%20b.mp4").is_some());
        assert_eq!(range("bytes=-5", 20), Some((15, 20)));
        assert_eq!(range("bytes=10-14", 20), Some((10, 15)));
        assert_eq!(range("bytes=20-", 20), None);
    }
}
