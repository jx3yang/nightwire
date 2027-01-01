//! A desktop registers the digest of a random, one-use ticket. A phone
//! exchanges it for authorization of its own random key. Neither direction
//! needs to transmit the PC's permanent key, even in the pairing response.
use crate::{config, validate_secret};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::Write,
    path::PathBuf,
    time::{Duration, Instant, SystemTime},
};
use subtle::ConstantTimeEq;
use tokio::sync::Mutex;

pub const LIFETIME: Duration = Duration::from_secs(120);

#[cfg(test)]
mod tests;

pub fn digest(value: &str) -> String {
    format!("{:x}", Sha256::digest(value.as_bytes()))
}

fn matches(left: &str, right: &str) -> bool {
    bool::from(left.as_bytes().ct_eq(right.as_bytes()))
}

struct Invite {
    id: String,
    started: Instant,
    wall: SystemTime,
    accepted: bool,
}
impl Invite {
    fn active(&self) -> bool {
        // Windows can suspend the monotonic clock during sleep.
        !self.accepted
            && self.started.elapsed() < LIFETIME
            && self.wall.elapsed().is_ok_and(|elapsed| elapsed < LIFETIME)
    }
}

struct State {
    devices: Vec<String>,
    invite: Option<Invite>,
}
pub(super) struct Phones {
    state: Mutex<State>,
    path: PathBuf,
    owner: String,
}

impl Phones {
    pub(super) fn load(path: PathBuf, host_key: &str) -> Result<Self> {
        let owner = digest(host_key);
        let devices = if path.try_exists()? {
            ensure!(path.metadata()?.len() <= 1024 * 1024);
            let (saved_owner, saved): (String, Vec<String>) =
                serde_json::from_slice(&config::unseal(fs::read(&path)?)?)?;
            if matches(&saved_owner, &owner) {
                for fingerprint in &saved {
                    validate_secret(fingerprint)?;
                }
                saved
            } else {
                // A rotated host key revokes all older device credentials.
                Vec::new()
            }
        } else {
            Vec::new()
        };
        Ok(Self {
            path,
            owner,
            state: Mutex::new(State {
                devices,
                invite: None,
            }),
        })
    }

    fn persist(&self, devices: &[String]) -> Result<()> {
        let protected = config::seal(serde_json::to_vec(&(&self.owner, devices))?)?;
        ensure!(protected.len() <= 1024 * 1024);
        let mut file =
            tempfile::NamedTempFile::new_in(self.path.parent().context("No mesh directory")?)?;
        file.write_all(&protected)?;
        file.as_file().sync_all()?;
        file.persist(&self.path)?;
        Ok(())
    }

    pub(super) async fn authorizes(&self, fingerprint: &str, redeem: bool) -> bool {
        let state = self.state.lock().await;
        if redeem {
            state
                .invite
                .as_ref()
                .is_some_and(|i| i.active() && matches(&i.id, fingerprint))
        } else {
            state.devices.iter().any(|key| matches(key, fingerprint))
        }
    }

    /// Only an authenticated local desktop may create, cancel or inspect
    /// an invitation. A delayed cancellation must not retire a newer QR.
    pub(super) fn control(&self, body: &Value) -> Result<Value> {
        let mut state = self.state.blocking_lock();
        let id = body["id"].as_str().context("Missing invitation")?;
        validate_secret(id)?;
        let action = body["action"].as_str().context("Missing action")?;
        if action == "begin" {
            state.invite = Some(Invite {
                id: id.to_owned(),
                started: Instant::now(),
                wall: SystemTime::now(),
                accepted: false,
            });
        } else {
            ensure!(matches!(action, "check" | "cancel" | "forget"));
        }
        let status = match state.invite.as_ref().filter(|i| i.id == id) {
            None => "closed",
            Some(_) if action == "cancel" => {
                state.invite = None;
                "closed"
            }
            Some(_) if action == "forget" => {
                self.persist(&[])?;
                state.devices.clear();
                state.invite = None;
                "forgotten"
            }
            Some(i) if i.accepted => "paired",
            Some(i) if i.active() => "waiting",
            _ => "closed",
        };
        Ok(json!({"status":status, "devices":state.devices.len()}))
    }

    // Called on a blocking thread. Recheck under the same lock as the
    // durable write: concurrent scans, cancellation and expiry have one winner.
    pub(super) fn redeem(&self, ticket: &str, body: &Value) -> Result<bool> {
        let fingerprint = body["fingerprint"]
            .as_str()
            .context("Missing fingerprint")?;
        validate_secret(fingerprint)?;
        ensure!(body["op"] == "phone_accept" && !matches(fingerprint, ticket));
        let mut state = self.state.blocking_lock();
        let State { devices, invite } = &mut *state;
        let Some(code) = invite
            .as_mut()
            .filter(|i| i.active() && matches(&i.id, ticket))
        else {
            return Ok(false);
        };
        if !devices.iter().any(|value| value == fingerprint) {
            let mut updated = devices.clone();
            updated.push(fingerprint.to_owned());
            self.persist(&updated)?;
            *devices = updated;
        }
        code.accepted = true;
        Ok(true)
    }
}
