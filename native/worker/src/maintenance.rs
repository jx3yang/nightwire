//! File handoff shared with the already installed Windows launcher.
use super::*;
use std::sync::atomic::Ordering;

pub fn action(v: &Value) -> Option<&'static str> {
    match v["data"]["name"].as_str()? {
        "update" if option(v, "source") == "local" => Some("local"),
        "update" => Some("update"),
        "restart" => Some("restart"),
        "rollback" => Some("rollback"),
        _ => None,
    }
}

fn handoff(store: &Store, tid: &str, action: &str) -> Result<Value> {
    ensure!(matches!(
        action,
        "local" | "update" | "restart" | "rollback"
    ));
    Ok(
        json!({"action":action,"owner_id":store.owner.parse::<u64>()?,
        "guild_id":store.guild.parse::<u64>()?, "channel_id":tid.parse::<u64>()?}),
    )
}

impl App {
    pub fn release(&self) -> String {
        env::var("NIGHTWIRE_RELEASE").unwrap_or_else(|_| "native".into())
    }

    pub async fn maintain(
        self: &Arc<Self>,
        v: &Value,
        tid: &str,
        action: &'static str,
    ) -> Result<()> {
        self.api.check(&self.store, tid).await?;
        if env::var_os("NIGHTWIRE_DESKTOP_CONTROL").is_some() {
            self.respond(
                v,
                "Desktop supervisor requested. Agent runners keep working during the switch."
                    .into(),
            )
            .await?;
            return node::primary::maintenance(self, tid, action);
        }
        let request = handoff(&self.store, tid, action)?;
        if action == "rollback" {
            ensure!(
                env::var_os("NIGHTWIRE_PREVIOUS").is_some(),
                "No previous release"
            )
        }
        if self.maintenance_pending.swap(true, Ordering::AcqRel) {
            return self
                .respond(
                    v,
                    "Maintenance is already pending. The original request is unchanged.".into(),
                )
                .await;
        }
        let message = if matches!(action, "local" | "update") {
            if handover::enabled() {
                "Update requested. Agent runners will keep working during the Discord reconnect."
                    .to_owned()
            } else {
                "Update queued. Keep sending work. Maintenance starts when all turns finish."
                    .to_owned()
            }
        } else {
            let _launches = self.launches.write().await;
            let live = self.live.lock().unwrap();
            self.draining.store(true, Ordering::Release);
            if action == "restart" && option(v, "force") == true {
                for tx in live.values() {
                    let _ = tx.send(Command::Stop);
                }
            }
            format!(
                "Discord app · {action} requested. Waiting for {} active turn(s). Watch for the online notice.",
                live.len()
            )
        };
        let result = self.respond(v, message).await;
        if result.is_err() {
            self.cancel_maintenance();
            return result;
        }
        let app = self.clone();
        let channel = tid.to_owned();
        tokio::spawn(async move {
            if app.drain(request, &channel).await.is_err() {
                app.cancel_maintenance();
                let _ = app
                    .api
                    .send(
                        &app.store,
                        &channel,
                        "Maintenance cancelled. Discord app still online.",
                        false,
                    )
                    .await;
            }
        });
        Ok(())
    }

    pub async fn ship(&self, tid: &str) -> Result<()> {
        if env::var_os("NIGHTWIRE_DESKTOP_CONTROL").is_some() {
            return node::primary::maintenance(self, tid, "local");
        }
        let request = handoff(&self.store, tid, "local")?;
        ensure!(!self.maintenance_pending.swap(true, Ordering::AcqRel));
        if let Err(e) = self.drain(request, tid).await {
            self.cancel_maintenance();
            return Err(e);
        }
        Ok(())
    }
    pub(crate) fn cancel_maintenance(&self) {
        self.runners.cancel();
        self.draining.store(false, Ordering::Release);
        self.maintenance_pending.store(false, Ordering::Release);
    }
    pub(crate) fn begin_handoff(&self, rolling: bool) -> bool {
        // Never queue a writer ahead of new work. Commit to the handoff
        // under the same lock submit_inner uses to register a turn.
        let live = self.live.lock().unwrap();
        let Ok(_events) = self.runners.gate.try_write() else {
            return false;
        };
        if !live.is_empty() && (!rolling || !self.runners.transferable(&live)) {
            return false;
        }
        let Ok(_gate) = self.launches.try_write() else {
            return false;
        };
        self.draining.store(true, Ordering::Release);
        self.runners.frozen.store(rolling, Ordering::Release);
        true
    }
    async fn drain(&self, request: Value, tid: &str) -> Result<()> {
        let started = epoch();
        let rolling =
            handover::enabled() && matches!(request["action"].as_str(), Some("local" | "update"));
        while !self.begin_handoff(rolling) {
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
        let listen = matches!(request["action"].as_str(), Some("local" | "update"))
            && self.control.join("listen-supported").is_file();
        let _=self.api
            .send(
                &self.store,
                tid,
                "🛠️ **Maintenance starting.** Keep posting in existing task threads. Nightwire will pick up those messages from Discord when it returns. Wait for the online notice for slash commands.",
                false,
            )
            .await;
        if rolling {
            self.runners.detach().await?;
        }
        let temporary = self.control.join("request.tmp");
        fs::write(&temporary, serde_json::to_vec(&request)?)?;
        fs::rename(
            temporary,
            self.control.join(if listen {
                "prepare.json"
            } else {
                "request.json"
            }),
        )?;
        if matches!(request["action"].as_str(), Some("update" | "local")) {
            let _ = self.store.db().and_then(|db| {
                Ok(db.execute(
                    "INSERT INTO metrics VALUES(?, 'update_pending', ?)",
                    [epoch(), started],
                )?)
            });
        }
        if !listen {
            self.shutdown.notify_one();
        }
        Ok(())
    }

    pub async fn online(&self) -> Result<()> {
        let path = self.control.join("notice.json");
        if !path.exists() {
            return Ok(());
        }
        let n: Value = serde_json::from_slice(&fs::read(&path)?)?;
        ensure!(
            n.get("owner_id")
                .is_none_or(|v| v.as_u64() == self.store.owner.parse::<u64>().ok())
        );
        ensure!(
            n.get("guild_id")
                .is_none_or(|v| v.as_u64() == self.store.guild.parse::<u64>().ok())
        );
        let status = match n["outcome"].as_str() {
            Some("success") => "complete",
            Some("failed") => "skipped · kept the working release",
            Some("rollback") => "failed · previous release restored",
            _ => "finished",
        };
        let tid = n["channel_id"]
            .as_u64()
            .map(|n| n.to_string())
            .unwrap_or_else(|| self.store.parent.clone());
        let text = format!(
            "**Nightwire is back online · Rust** · Maintenance {status}.\nChecking task threads for missed messages. No need to resend.\n{}\nRunning `{}` · {} supervisor · /health · /help · /rollback",
            self.runners.status(),
            self.release(),
            if env::var_os("NIGHTWIRE_NATIVE_SUPERVISOR").is_some() {
                "Rust"
            } else {
                "standalone"
            }
        );
        if tid == self.store.parent
            || self
                .api
                .send(&self.store, &tid, &text, false)
                .await
                .is_err()
        {
            self.api
                .send(&self.store, &self.store.parent, &text, false)
                .await?;
        }
        fs::remove_file(path)?;
        Ok(())
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn source_and_identity() {
        let mut v = json!({"data":{"name":"update"}});
        assert_eq!(action(&v), Some("update"));
        v["data"]["options"] = json!([{"name":"source","value":"local"}]);
        assert_eq!(action(&v), Some("local"));
        v["data"]["name"] = json!("ask");
        assert_eq!(action(&v), None);
        let s = Store {
            file: PathBuf::new(),
            owner: "123".into(),
            guild: "456".into(),
            parent: "789".into(),
            hourly: false,
        };
        assert_eq!(
            handoff(&s, "789", "rollback").unwrap(),
            json!({"action":"rollback","owner_id":123,"guild_id":456,"channel_id":789})
        );
        assert!(handoff(&s, "789", "run").is_err());
    }
}
