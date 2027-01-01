//! Paired clients send a bounded 16 kHz mono PCM segment. No session or chat writes.
use anyhow::{Result, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use tokio::sync::Semaphore;

fn wav(data: &str) -> Result<Vec<u8>> {
    let pcm = STANDARD.decode(data)?;
    ensure!((2..=16 * 32000).contains(&pcm.len()) && pcm.len() % 2 == 0);
    let n = pcm.len() as u32;
    let mut out = Vec::with_capacity(44 + pcm.len());
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(n + 36).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt \x10\0\0\0\x01\0\x01\0");
    out.extend_from_slice(&16000u32.to_le_bytes());
    out.extend_from_slice(&32000u32.to_le_bytes());
    out.extend_from_slice(b"\x02\0\x10\0data");
    out.extend_from_slice(&n.to_le_bytes());
    out.extend_from_slice(&pcm);
    Ok(out)
}

pub(super) async fn handle(body: Value) -> Result<Value> {
    static SLOTS: Semaphore = Semaphore::const_new(3);
    let permit = SLOTS.try_acquire()?;
    tokio::task::spawn_blocking(move || {
        let _permit = permit;
        let home = speech::home();
        ensure!(speech::installed(&home));
        let (op, audio) = match body.get("pcm") {
            None => ("load", Vec::new()),
            Some(Value::String(data)) => ("hear", wav(data)?),
            _ => anyhow::bail!("invalid audio"),
        };
        let result = speech::Client::new(home).ask(&json!({"op":op,"hints":[]}), &audio)?;
        ensure!(result["ok"] == true);
        Ok(json!({"ready":true,"text":result["text"].as_str().unwrap_or_default()}))
    })
    .await?
}

#[test]
fn phone_pcm_has_fixed_format_and_bounds() {
    let bytes = wav("AAABAA==").unwrap();
    assert_eq!(bytes.len(), 48);
    assert_eq!(&bytes[24..28], &16000u32.to_le_bytes());
    assert_eq!(&bytes[36..], b"data\x04\0\0\0\0\0\x01\0");
    for bad in ["", "AA==", "!"] {
        assert!(wav(bad).is_err());
    }
    assert!(wav(&STANDARD.encode(vec![0; 16 * 32000 + 2])).is_err());
}
