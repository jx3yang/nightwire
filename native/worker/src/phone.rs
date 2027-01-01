//! Pair one same-account Tailscale phone. No LAN listener or public tunnel.
use super::*;
use std::net::Ipv4Addr;
use std::process::Stdio;

fn address(node: &Value) -> Option<Ipv4Addr> {
    node["TailscaleIPs"].as_array()?.iter().find_map(|ip| {
        let addr = ip.as_str()?.parse::<Ipv4Addr>().ok()?;
        let [a, b, _, _] = addr.octets();
        (a == 100 && (64..128).contains(&b)).then_some(addr)
    })
}

async fn status() -> Result<Value> {
    let mut cmd = tokio::process::Command::new(r"C:\Program Files\Tailscale\tailscale.exe");
    cmd.args(["status", "--json"])
        .creation_flags(0x08000000)
        .kill_on_drop(true)
        .stdin(Stdio::null())
        .stderr(Stdio::null());
    let result = tokio::time::timeout(Duration::from_secs(3), cmd.output()).await??;
    ensure!(
        result.status.success(),
        "Sign in to Tailscale on Windows first."
    );
    let status: Value = serde_json::from_slice(&result.stdout)?;
    ensure!(
        status["BackendState"] == "Running",
        "Connect Tailscale first."
    );
    Ok(status)
}

pub(crate) async fn clients() -> Result<(Ipv4Addr, Vec<Ipv4Addr>)> {
    let state = status().await?;
    let this = &state["Self"];
    let user = this["UserID"]
        .as_u64()
        .filter(|u| *u != 0)
        .context("No account")?;
    let ip = address(this).context("No tailnet address")?;
    let peers: Vec<_> = state["Peer"]
        .as_object()
        .context("No peers")?
        .values()
        .filter(|peer| peer["UserID"] == user)
        .filter_map(address)
        .filter(|p| *p != ip)
        .collect();
    ensure!(!peers.is_empty());
    Ok((ip, peers))
}

fn select(status: &Value, pin: Option<&str>) -> Result<(String, Ipv4Addr, Ipv4Addr)> {
    let laptop = &status["Self"];
    let user = laptop["UserID"]
        .as_u64()
        .filter(|u| *u != 0)
        .context("Missing Tailscale owner")?;
    let mut phones = status["Peer"]
        .as_object()
        .context("No Tailscale peers")?
        .values()
        .filter(|p| {
            p["UserID"] == user && matches!(p["OS"].as_str(), Some("android" | "iOS" | "ios"))
        })
        .filter_map(|p| Some((p["ID"].as_str()?, address(p)?)))
        .filter(|(id, _)| !id.is_empty() && pin.is_none_or(|wanted| wanted == *id));
    let (id, peer) = phones
        .next()
        .context("Connect your phone to the same Tailscale account first.")?;
    ensure!(
        phones.next().is_none(),
        "Multiple phones. Specify NIGHTWIRE_PHONE_ID for this pairing command."
    );
    let local = address(laptop).context("Missing Tailscale IPv4")?;
    ensure!(peer != local);
    Ok((id.into(), local, peer))
}

pub async fn pair(home: &std::path::Path, enable: bool) -> Result<()> {
    let path = home.join("phone.id");
    if !enable {
        if path.try_exists()? {
            fs::remove_file(path)?;
        }
        println!("Mobile previews disabled.");
        return Ok(());
    }
    let (id, _, _) = select(
        &status().await?,
        env::var("NIGHTWIRE_PHONE_ID").ok().as_deref(),
    )?;
    fs::write(path, id)?;
    println!("Phone paired. Use /resend for an HTML preview or /health for the dashboard.");
    Ok(())
}

pub async fn endpoint(s: &Store) -> Option<(Ipv4Addr, Ipv4Addr, String)> {
    let pin = fs::read_to_string(s.file.with_file_name("phone.id")).ok()?;
    let (id, local, remote) = select(&status().await.ok()?, Some(&pin)).ok()?;
    Some((local, remote, id))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_paired_phone_on_same_account() {
        let mut v = json!({"Self":{"UserID":1,"TailscaleIPs":["100.64.1.1"]},"Peer":{
            "a":{"ID":"a","UserID":1,"OS":"android","TailscaleIPs":["100.99.1.1"]},
            "b":{"ID":"b","UserID":2,"OS":"iOS","TailscaleIPs":["100.99.1.2"]}}});
        assert_eq!(select(&v, None).unwrap().0, "a");
        assert!(select(&v, Some("b")).is_err());
        v["Peer"]["b"]["UserID"] = json!(1);
        assert!(select(&v, None).is_err());
        assert_eq!(select(&v, Some("a")).unwrap().0, "a");
        v["Self"]["TailscaleIPs"] = json!(["192.168.0.1", "0.0.0.0", "100.128.0.1"]);
        assert!(select(&v, Some("a")).is_err());
    }
}
