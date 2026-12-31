//! One short-lived, unused server. No session, model input or writer lock.
use super::*;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::process::ChildStdout;
use tokio::sync::oneshot;

pub(super) type Ready = (Server, BufReader<ChildStdout>);

#[derive(Clone, Default)]
pub struct Warmup(Arc<Mutex<Option<Slot>>>, Option<UnboundedSender<Sample>>);

pub enum Sample {
    Metric(&'static str, f64),
    Ready(u32, std::sync::Weak<()>),
}

fn record(tx: &Option<UnboundedSender<Sample>>, name: &'static str, seconds: f64) {
    if let Some(tx) = tx {
        let _ = tx.send(Sample::Metric(name, seconds));
    }
}

pub(super) struct Trace {
    pub initialized: bool,
    pub start: std::time::Instant,
    pub tx: Option<UnboundedSender<Sample>>,
}

impl Trace {
    pub fn mark(&self, resume: bool, delta: bool) {
        let name = match (self.initialized, resume, delta) {
            (true, true, false) => "warm_resume",
            (false, true, false) => "cold_resume",
            (true, false, false) => "warm_new",
            (false, false, false) => "cold_new",
            (true, true, true) => "warm_resume_delta",
            (false, true, true) => "cold_resume_delta",
            (true, false, true) => "warm_new_delta",
            (false, false, true) => "cold_new_delta",
        };
        record(&self.tx, name, self.start.elapsed().as_secs_f64());
    }
}

struct Slot {
    _idle: Arc<()>,
    cwd: PathBuf,
    config: u64,
    access: Access,
    ready: oneshot::Receiver<Ready>,
    expires: tokio::time::Instant,
}

// A server can read inherited defaults at startup. Do not cache the contents.
fn config_key(cwd: &Path) -> Option<u64> {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let home = PathBuf::from(env::var_os(if cfg!(windows) {
        "USERPROFILE"
    } else {
        "HOME"
    })?);
    let mut hash = DefaultHasher::new();
    #[cfg(windows)]
    nightwire_jobs::paths().hash(&mut hash);
    for dir in std::iter::once(home.as_path()).chain(cwd.ancestors()) {
        let path = dir.join(".codex/config.toml");
        match fs::read(&path) {
            Ok(bytes) => {
                path.hash(&mut hash);
                bytes.hash(&mut hash);
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) => return None,
        }
    }
    Some(hash.finish())
}

async fn prepare(cmd: tokio::process::Command) -> Result<Ready> {
    let mut server = Server::spawn(cmd)?;
    let mut reader = BufReader::new(server.child.stdout.take().ok_or(LOST)?);
    let writer = server.child.stdin.as_mut().ok_or(LOST)?;
    send(writer, initialize()).await?;
    let mut line = String::new();
    reader.read_line(&mut line).await.map_err(|_| LOST)?;
    let reply: Value = serde_json::from_str(&line).map_err(|_| PROTOCOL)?;
    if reply["id"] != 1 || !reply["result"].is_object() || reply.get("error").is_some() {
        return Err(PROTOCOL.into());
    }
    send(writer, json!({"method":"initialized"})).await?;
    Ok((server, reader))
}

impl Warmup {
    pub fn monitored(tx: UnboundedSender<Sample>) -> Self {
        Self(Default::default(), Some(tx))
    }
    pub fn start(&self, cwd: PathBuf, access: Access) {
        self.schedule(cwd, access, Duration::from_secs(30), command);
    }

    fn schedule(
        &self,
        cwd: PathBuf,
        access: Access,
        ttl: Duration,
        build: fn(&Path, Option<Access>) -> Result<tokio::process::Command>,
    ) {
        let now = tokio::time::Instant::now();
        let Some(config) = config_key(&cwd) else {
            return;
        };
        let mut slot = self.0.lock().unwrap();
        if slot.as_ref().is_some_and(|s| {
            s.expires > now && s.cwd == cwd && s.access == access && s.config == config
        }) {
            return;
        }
        let (mut tx, ready) = oneshot::channel();
        let idle = Arc::new(());
        let waiting = Arc::downgrade(&idle);
        let metrics = self.1.clone();
        if slot.is_some() {
            record(&metrics, "pre_replaced", 1.);
        }
        record(&metrics, "pre_attempt", 1.);
        let expires = now + ttl;
        *slot = Some(Slot {
            _idle: idle,
            config,
            cwd: cwd.clone(),
            access,
            ready,
            expires,
        });
        let weak = Arc::downgrade(&self.0);
        tokio::spawn(async move {
            let Ok(cmd) = build(&cwd, Some(access)) else {
                record(&metrics, "pre_failed", 1.);
                return;
            };
            tokio::select! {
                biased;
                _=tx.closed()=>return,
                _=tokio::time::sleep_until(expires)=>{},
                result=prepare(cmd)=>{
                    let Ok(server)=result else{record(&metrics,"pre_failed",1.);return};
                    record(&metrics,"pre_init",now.elapsed().as_secs_f64());
                    if let (Some(tx),Some(pid))=(&metrics,server.0.child.id()){
                        let _=tx.send(Sample::Ready(pid,waiting));
                    }
                    if tx.send(server).is_err(){return}
                    tokio::time::sleep_until(expires).await;
                }
            }
            if let Some(cache) = weak.upgrade() {
                let mut slot = cache.lock().unwrap();
                if slot
                    .as_ref()
                    .is_some_and(|s| s.expires <= tokio::time::Instant::now())
                {
                    record(&metrics, "pre_expired", 1.);
                    *slot = None;
                }
            }
        });
    }

    async fn take(&self, req: &Request) -> Option<Ready> {
        let item = {
            let mut slot = self.0.lock().unwrap();
            let item = slot.as_ref()?;
            if item.cwd != req.cwd || item.access != req.access {
                return None;
            }
            slot.take()?
        };
        if item.expires <= tokio::time::Instant::now() {
            return None;
        }
        // A quick Send can race initialization. Join that work once, with a
        // bounded fallback before any thread or prompt has been submitted.
        let mut ready = item.ready.await.ok()?;
        if config_key(&req.cwd) != Some(item.config) {
            record(&self.1, "pre_stale", 1.);
            return None;
        }
        if ready.0.child.try_wait().ok()?.is_some() {
            return None;
        }
        Some(ready)
    }

    pub async fn run(&self, req: Request, commands: Commands, events: Events) -> Result<()> {
        let start = std::time::Instant::now();
        let prepared = tokio::time::timeout(Duration::from_millis(500), self.take(&req))
            .await
            .unwrap_or_else(|_| {
                record(&self.1, "pre_timeout", 1.);
                None
            });
        if prepared.is_some() {
            record(&self.1, "pre_used", start.elapsed().as_secs_f64());
        }
        let trace = Trace {
            initialized: prepared.is_some(),
            start,
            tx: self.1.clone(),
        };
        execute(req, commands, events, prepared, trace).await
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use tokio::sync::mpsc::unbounded_channel;
    fn fake(cwd: &Path, _: Option<Access>) -> Result<tokio::process::Command> {
        let mut cmd = tokio::process::Command::new(
            PathBuf::from(env::var_os("SystemRoot").unwrap())
                .join(r"System32\WindowsPowerShell\v1.0\powershell.exe"),
        );
        cmd.current_dir(cwd).args(["-NoProfile","-NonInteractive","-Command",r#"
        function Read-Frame { [Console]::ReadLine() | ConvertFrom-Json }
        if ((Read-Frame).method -ne 'initialize'){exit 1}
        [Console]::WriteLine('{"id":1,"result":{}}')
        if ((Read-Frame).method -ne 'initialized'){exit 2}
        $open=Read-Frame
        if ($open.method -ne 'thread/resume' -or $open.params.model -ne 'fresh-model'){exit 3}
        $sid=$open.params.threadId
        [Console]::WriteLine((@{id=2;result=@{thread=@{id=$sid};cwd=$open.params.cwd;approvalPolicy='never';sandbox=@{type='readOnly';networkAccess=$false}}}|ConvertTo-Json -Depth 6 -Compress))
        $turn=Read-Frame
        if ($turn.method -ne 'turn/start' -or $turn.params.effort -ne 'high'){exit 4}
        [Console]::WriteLine('{"id":3,"result":{"turn":{"id":"turn1"}}}')
        [Console]::WriteLine((@{method='turn/completed';params=@{threadId=$sid;turn=@{id='turn1';status='completed'}}}|ConvertTo-Json -Depth 6 -Compress))
        "#]).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).kill_on_drop(true);
        Ok(cmd)
    }
    #[tokio::test]
    async fn initialized_server_is_single_use_and_applies_latest_settings() {
        let cache = Warmup::default();
        let mut req = Request {
            cwd: env::current_dir().unwrap(),
            session: Some("00000000-0000-0000-0000-000000000001".into()),
            access: Access::ReadOnly,
            model: None,
            effort: None,
            prompt: "fixture".into(),
            images: vec![],
        };
        cache.schedule(req.cwd.clone(), req.access, Duration::from_secs(30), fake);
        req.model = Some("fresh-model".into());
        req.effort = Some("high".into());
        req.access = Access::FullHost;
        assert!(cache.take(&req).await.is_none());
        req.access = Access::ReadOnly;
        let prepared = tokio::time::timeout(Duration::from_secs(15), cache.take(&req))
            .await
            .unwrap()
            .unwrap();
        assert!(cache.take(&req).await.is_none());
        let (_guard, commands) = unbounded_channel();
        let (events, mut received) = unbounded_channel();
        let (metrics, mut samples) = unbounded_channel();
        tokio::time::timeout(
            Duration::from_secs(10),
            execute(
                req,
                commands,
                events,
                Some(prepared),
                Trace {
                    initialized: true,
                    start: std::time::Instant::now(),
                    tx: Some(metrics),
                },
            ),
        )
        .await
        .unwrap()
        .unwrap();
        assert!(matches!(received.recv().await, Some(Event::Session(_))));
        assert!(
            matches!(received.recv().await,Some(Event::AgentSettings(Some(m),Some(e))) if m=="fresh-model" && e=="high")
        );
        assert!(matches!(received.recv().await, Some(Event::Answer(_))));
        assert!(matches!(
            samples.recv().await,
            Some(Sample::Metric("warm_resume", _))
        ));
    }
    #[tokio::test]
    async fn changed_config_discards_prepared_slot() {
        let cache = Warmup::default();
        let cwd = env::current_dir().unwrap();
        cache.schedule(cwd.clone(), Access::ReadOnly, Duration::from_secs(30), fake);
        cache.0.lock().unwrap().as_mut().unwrap().config ^= 1;
        let req = Request {
            cwd,
            session: None,
            access: Access::ReadOnly,
            model: None,
            effort: None,
            prompt: String::new(),
            images: vec![],
        };
        assert!(cache.take(&req).await.is_none());
        assert!(cache.0.lock().unwrap().is_none());
    }
    #[tokio::test]
    async fn abandoned_draft_expires() {
        let cache = Warmup::default();
        cache.schedule(
            env::current_dir().unwrap(),
            Access::ReadOnly,
            Duration::from_millis(100),
            fake,
        );
        tokio::time::timeout(Duration::from_secs(5), async {
            while cache.0.lock().unwrap().is_some() {
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        })
        .await
        .unwrap();
    }
}
