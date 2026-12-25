//! One-hour, thread-scoped HTML previews with streaming media ranges.
use super::*;
use std::{
    io::SeekFrom,
    path::{Component, Path},
};
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

fn asset(dir: &Path, name: &str) -> Option<PathBuf> {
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
    host: String,
    key: String,
    db: PathBuf,
    root: PathBuf,
    path: PathBuf,
    tid: String,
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
        let path = if name.is_empty() {
            self.path.clone()
        } else {
            asset(self.path.parent().context("parent")?, name).context("asset")?
        };
        let db = rusqlite::Connection::open_with_flags(
            &self.db,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )?;
        ensure!(
            db.query_row("SELECT cwd FROM threads WHERE id=?", [&self.tid], |r| {
                r.get::<_, String>(0)
            })? == self.root.to_string_lossy()
        );
        drop(db);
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
            "text/html; charset=utf-8"
        } else {
            mime(&files::extension(&path)).context("mime")?
        };
        let headers = format!(
            "HTTP/1.1 {status}\r\nContent-Type: {content}\r\nContent-Length: {}\r\n{r}Accept-Ranges: bytes\r\nCache-Control: no-store\r\nReferrer-Policy: no-referrer\r\nX-Content-Type-Options: nosniff\r\nContent-Security-Policy: sandbox allow-scripts; default-src 'none'; base-uri 'none'; frame-ancestors 'none'; script-src 'self' 'unsafe-inline'; style-src 'self' 'unsafe-inline'; img-src 'self' data:; font-src 'self' data:; media-src 'self' data: blob:\r\nConnection: close\r\n\r\n",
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

pub async fn link(app: &App, tid: &str, root: &Path, path: &Path) -> Result<String> {
    let server = TcpListener::bind("127.0.0.1:0").await?;
    let host = server.local_addr()?.to_string();
    let key = format!("/{}/", files::token()?);
    let url = format!("http://{host}{key}");
    let page = Arc::new(Page {
        host,
        key,
        root: root.to_owned(),
        db: app.store.file.clone(),
        tid: tid.into(),
        path: path.to_owned(),
    });
    tokio::spawn(async move {
        let _ = tokio::time::timeout(Duration::from_secs(3600), async {
            while let Ok((mut stream, _)) = server.accept().await {
                let page = page.clone();
                tokio::spawn(async move {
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
