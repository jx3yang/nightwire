// Tailscale Serve handles inbound TCP even when Windows blocks new listeners.
// The foreground registration is removed when its owning preview is dropped.
use anyhow::{Context, Result, ensure};
use std::{net::Ipv4Addr, process::Stdio, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, BufReader},
    net::{TcpListener, TcpStream},
    process::{Child, Command},
    time::timeout,
};

pub(super) struct Relay(#[allow(dead_code)] Child);
pub(super) async fn bind(ip: Ipv4Addr) -> Result<(TcpListener, String, Option<Relay>)> {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
    let local = listener.local_addr()?;
    let host = format!("{ip}:{}", local.port());
    if ip.is_loopback() {
        return Ok((listener, host, None));
    }
    ensure!(matches!(ip.octets(), [100, 64..=127, _, _]));
    let mut child = Command::new(r"C:\Program Files\Tailscale\tailscale.exe")
        .args([
            "serve",
            &format!("--tcp={}", local.port()),
            "--proxy-protocol=1",
            &format!("tcp://{local}"),
        ])
        .kill_on_drop(true)
        .creation_flags(0x08000000)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let mut lines = BufReader::new(child.stdout.take().context("Serve output")?).lines();
    timeout(Duration::from_secs(6), async {
        while let Some(line) = lines.next_line().await? {
            if line.trim().ends_with(&format!("tcp://{local}")) {
                return Ok::<_, anyhow::Error>(());
            }
        }
        anyhow::bail!("Tailscale Serve unavailable")
    })
    .await??;
    Ok((listener, host, Some(Relay(child))))
}

pub(super) async fn allowed(socket: &mut TcpStream, peers: &[Ipv4Addr], forwarded: bool) -> bool {
    let Ok(addr) = socket.peer_addr() else {
        return false;
    };
    if !forwarded {
        return peers.iter().any(|p| addr.ip() == *p);
    }
    if !addr.ip().is_loopback() {
        return false;
    }
    timeout(Duration::from_secs(3), async {
        let mut buf = [0u8; 108];
        for i in 0..buf.len() {
            if socket.read_exact(&mut buf[i..=i]).await.is_err() {
                return false;
            }
            if buf[i] == b'\n' {
                let Ok(line) = std::str::from_utf8(&buf[..=i]) else {
                    return false;
                };
                let mut parts = line.split_ascii_whitespace();
                return parts.next() == Some("PROXY")
                    && parts.next() == Some("TCP4")
                    && parts
                        .next()
                        .and_then(|s| s.parse::<Ipv4Addr>().ok())
                        .is_some_and(|ip| peers.contains(&ip));
            }
        }
        false
    })
    .await
    .unwrap_or(false)
}

#[tokio::test]
async fn forwarded_peer_is_checked_without_consuming_http() -> Result<()> {
    use tokio::io::AsyncWriteExt;
    let (server, _, _) = bind(Ipv4Addr::LOCALHOST).await?;
    for (header, ok) in [
        ("PROXY TCP4 100.70.1.1 100.70.1.3 1234 4321", true),
        ("PROXY TCP4 100.70.1.2 100.70.1.3 1234 4321", false),
        ("GET / HTTP/1.1", false),
    ] {
        let mut c = TcpStream::connect(server.local_addr()?).await?;
        c.write_all(format!("{header}\r\nGET /").as_bytes()).await?;
        let (mut s, _) = server.accept().await?;
        assert_eq!(
            allowed(&mut s, &[Ipv4Addr::new(100, 70, 1, 1)], true).await,
            ok
        );
        assert_eq!(s.read_u8().await?, b'G');
    }
    Ok(())
}
