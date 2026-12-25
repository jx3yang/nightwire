//! Temporary, ordered image inputs for a single Discord message.
use anyhow::{Context, Result, ensure};
use futures_util::{StreamExt, stream};
use reqwest::{Client, Response, Url};
use serde_json::Value;
use std::path::Path;
use tempfile::TempDir;
use tokio::io::{AsyncWriteExt, BufWriter};

fn attachment(value: &Value) -> Result<(Url, u64)> {
    let url = Url::parse(value["url"].as_str().context("Missing attachment URL")?)
        .map_err(|_| anyhow::anyhow!("Invalid attachment URL"))?;
    ensure!(
        url.scheme() == "https"
            && matches!(
                url.host_str(),
                Some("cdn.discordapp.com" | "media.discordapp.net")
            )
            && url.username().is_empty()
            && url.password().is_none()
            && url.port().is_none()
            && url.fragment().is_none()
            && url.path().starts_with("/attachments/"),
        "Invalid Discord attachment URL"
    );
    let size = value["size"]
        .as_u64()
        .filter(|n| *n > 0)
        .context("Empty or missing attachment")?;
    Ok((url, size))
}

fn extension(header: &[u8]) -> Result<&'static str> {
    match header {
        [137, 80, 78, 71, 13, 10, 26, 10, ..] => Ok("png"),
        [0xff, 0xd8, 0xff, ..] => Ok("jpeg"),
        [b'G', b'I', b'F', b'8', b'7' | b'9', b'a', ..] => Ok("gif"),
        [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'E', b'B', b'P'] => Ok("webp"),
        _ => anyhow::bail!("Expected a PNG, JPEG, GIF or WebP image"),
    }
}

async fn stage(dir: &Path, index: usize, size: u64, mut response: Response) -> Result<()> {
    ensure!(response.status().is_success(), "Attachment download failed");
    let name = format!("{index:08}");
    let part = dir.join(format!("{name}.part"));
    let mut file = BufWriter::new(tokio::fs::File::create_new(&part).await?);
    let mut head = Vec::with_capacity(12);
    let mut left = size;
    while let Some(bytes) = response
        .chunk()
        .await
        .map_err(reqwest::Error::without_url)?
    {
        left = left
            .checked_sub(bytes.len() as u64)
            .context("Oversized attachment")?;
        head.extend_from_slice(&bytes[..bytes.len().min(12 - head.len())]);
        file.write_all(&bytes).await?;
    }
    ensure!(left == 0, "Incomplete attachment");
    file.flush().await?;
    drop(file);
    tokio::fs::rename(part, dir.join(format!("{name}.{}", extension(&head)?))).await?;
    Ok(())
}

/// Use the worker's redirect-disabled client. Never send bot authorization to the CDN.
/// Keep the returned directory alive through the turn, sorting filenames for Codex.
pub async fn download(http: &Client, attachments: &[Value]) -> Result<TempDir> {
    let items = attachments
        .iter()
        .map(attachment)
        .collect::<Result<Vec<_>>>()?;
    let tmp = tempfile::Builder::new()
        .prefix("nightwire-images-")
        .tempdir()?;
    let dir = tmp.path();
    // Limit concurrent transfers without imposing a file-size or batch-size policy.
    // Finish outstanding writes before removing the directory on batch failure.
    let results = stream::iter(items.into_iter().enumerate())
        .map(|(index, (url, size))| async move {
            let response = http
                .get(url)
                .send()
                .await
                .map_err(reqwest::Error::without_url)?;
            stage(dir, index, size, response).await
        })
        .buffer_unordered(3)
        .collect::<Vec<_>>()
        .await;
    for result in results {
        result?;
    }
    Ok(tmp)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use tokio::io::AsyncReadExt;
    use tokio::net::TcpListener;

    #[test]
    fn only_signed_or_plain_discord_attachment_paths() {
        for url in [
            "https://cdn.discordapp.com/attachments/1/2/file.png?ex=123&hm=signed",
            "https://media.discordapp.net/attachments/1/2/file.jpg",
        ] {
            assert!(attachment(&json!({"url":url,"size":12})).is_ok());
        }
        for url in [
            "http://cdn.discordapp.com/attachments/test",
            "https://cdn.discordapp.com:123/attachments/test",
            "https://cdn.discordapp.com.evil.test/attachments/test",
            "https://abc:secret@cdn.discordapp.com/attachments/test",
            "https://cdn.discordapp.com@localhost/attachments/test",
            "https://cdn.discordapp.com/attachments/../other",
        ] {
            assert!(attachment(&json!({"url":url,"size":12})).is_err());
        }
    }

    #[test]
    fn detect_image_by_content() {
        assert_eq!(extension(b"\xff\xd8\xff").unwrap(), "jpeg");
        assert_eq!(extension(b"RIFF1234WEBP").unwrap(), "webp");
        assert_eq!(extension(b"GIF89a").unwrap(), "gif");
        assert!(extension(b"not an image").is_err());
    }

    async fn fixture() -> Response {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut req = [0; 1024];
            let mut end = 0;
            while !req[..end].ends_with(b"\r\n\r\n") {
                let count = socket.read(&mut req[end..]).await.unwrap();
                assert_ne!(count, 0);
                end += count;
            }
            socket
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 8\r\n\r\n\x89PNG\r\n\x1a\n")
                .await
                .unwrap();
        });
        Client::builder()
            .no_proxy()
            .build()
            .unwrap()
            .get(format!("http://{addr}/"))
            .send()
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn generated_names_sort_and_drop_together() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().to_owned();
        for i in [10, 2] {
            stage(&root, i, 8, fixture().await).await.unwrap();
        }
        let mut files = std::fs::read_dir(&root)
            .unwrap()
            .map(|v| v.unwrap().file_name().into_string().unwrap())
            .collect::<Vec<_>>();
        files.sort();
        assert_eq!(files, ["00000002.png", "00000010.png"]);
        assert!(stage(&root, 3, 9, fixture().await).await.is_err());
        assert!(stage(&root, 4, 7, fixture().await).await.is_err());
        drop(tmp);
        assert!(!root.exists());
    }
}
