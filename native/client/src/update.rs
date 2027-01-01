//! Client-only restart and explicit local component updates. The host owns turns and
//! provider processes. Neither an update nor a relaunch sends a chat request.
use super::*;
use anyhow::{Context as _, Result, ensure};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    env, fs,
    io::{self, Write},
    os::windows::{fs::MetadataExt, process::CommandExt},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::mpsc::{self, Receiver, TryRecvError},
};

const EXE: &str = "nightwire-client.exe";
pub(super) fn launcher() -> Option<PathBuf> {
    let checkout = Checkout::locate(env::current_exe().ok()?)?;
    let path = checkout
        .root
        .join("native")
        .join("target")
        .join("release")
        .join(EXE);
    plain(&path, false).ok()?;
    Some(path)
}
const WAIT: &str = "Waiting for the current send receipt…";
const HIDING: u32 = 0x08000000; // CREATE_NO_WINDOW
const CHECK_FAILED: &str = "Couldn’t verify the desktop build. Your current window is still open.";
const BUILD_FAILED: &str = "Desktop build failed. Run build.cmd in the checkout for details.";
const START_FAILED: &str = "The new window didn’t open. Your drafts are still here.";

fn plain(path: &Path, dir: bool) -> Result<()> {
    let m = fs::symlink_metadata(path)?;
    ensure!(m.file_attributes() & 0x400 == 0 && if dir { m.is_dir() } else { m.is_file() });
    Ok(())
}
fn digest(path: &Path) -> Result<String> {
    plain(path, false)?;
    let mut h = Sha256::new();
    io::copy(&mut fs::File::open(path)?, &mut h)?;
    Ok(format!("{:x}", h.finalize()))
}
fn hex(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

// The checkout is determined by the local executable, never a chat, host
// response, URI, current directory or path from the build manifest.
#[derive(Clone)]
struct Checkout {
    root: PathBuf,
    current: PathBuf,
}
impl Checkout {
    fn locate(current: PathBuf) -> Option<Self> {
        let target = current.ancestors().find(|p| p.ends_with("native/target"))?;
        let root = target.parent()?.parent()?.to_owned();
        for p in [&root, target, target.parent()?] {
            plain(p, true).ok()?;
        }
        plain(&root.join("build.cmd"), false).ok()?;
        plain(&root.join("native/client/Cargo.toml"), false).ok()?;
        Some(Self { root, current })
    }
    fn cache(&self) -> PathBuf {
        self.root.join("native/target/desktop")
    }
    fn path(&self) -> Result<PathBuf> {
        let dir = self.cache();
        plain(&dir, true)?;
        let report = dir.join("status.json");
        plain(&report, false)?;
        ensure!(report.metadata()?.len() < 4096);
        let info: Value = serde_json::from_slice(&fs::read(report)?)?;
        let hash = field(&info, "client");
        ensure!(info["state"] == "ready" && hex(hash) && hex(field(&info, "source")));
        let version = dir.join(hash);
        plain(&version, true)?;
        let exe = version.join(EXE);
        plain(&exe, false)?;
        Ok(exe)
    }
    fn verified(&self) -> Result<PathBuf> {
        let exe = self.path()?;
        let hash = digest(&exe)?;
        ensure!(exe.parent() == Some(self.cache().join(hash).as_path()));
        Ok(exe)
    }
    fn build(&self) -> Result<()> {
        let result = hidden("cmd.exe")?
            .current_dir(&self.root)
            .args(["/D", "/C", r".\build.cmd"])
            .status()?;
        ensure!(result.success());
        Ok(())
    }
}
fn hidden(tool: &str) -> Result<Command> {
    let path = PathBuf::from(env::var_os("SystemRoot").context("Windows unavailable")?)
        .join("System32")
        .join(tool);
    let mut cmd = Command::new(path);
    cmd.creation_flags(HIDING)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    Ok(cmd)
}

// Launch from the actual desktop. A GUI relaunched by a build or agent job
// must outlive the temporary console that started it. No shell interpolation.
fn launch(exe: &Path, args: &str) -> Result<()> {
    let mut child = hidden(r"WindowsPowerShell\v1.0\powershell.exe")?
        .env("NW_DESKTOP_EXE", exe)
        .env("NW_DESKTOP_ARGS", args)
        .args([
            "-NoLogo",
            "-NoProfile",
            "-NonInteractive",
            "-WindowStyle",
            "Hidden",
            "-Command",
            r#"
$ErrorActionPreference='Stop'
$windows=(New-Object -ComObject Shell.Application).Windows()
$location=[object]0
$root=[object]0
$desktopHwnd=0
$desktop=$windows.FindWindowSW([ref]$location,[ref]$root,8,[ref]$desktopHwnd,1)
$app=$desktop.Document.Application
if(!$app){exit 1}
$exe=Get-Item -LiteralPath $env:NW_DESKTOP_EXE
$app.ShellExecute($exe.FullName,[string]$env:NW_DESKTOP_ARGS,$exe.DirectoryName,'open',1)
"#,
        ])
        .spawn()?;
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(15) {
        if let Some(result) = child.try_wait()? {
            ensure!(result.success());
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let _ = child.kill();
    let _ = child.wait();
    anyhow::bail!("Explorer unavailable")
}

// If someone opens Cargo's output, hop to its tested, immutable copy before
// taking the window lock. A fresh checkout can always rebuild while in use.
pub(super) fn redirect(recent: bool) -> bool {
    let Some(c) = env::current_exe().ok().and_then(Checkout::locate) else {
        return false;
    };
    if c.current != c.root.join("native/target/release").join(EXE) {
        return false;
    }
    // Cargo may already have overwritten its output before a test failed.
    // Prefer the last verified copy even in that case.
    c.verified()
        .is_ok_and(|exe| launch(&exe, if recent { "--recent" } else { "" }).is_ok())
}

#[derive(Default, Serialize, Deserialize, Clone)]
pub struct Layout {
    pub size: Option<[f32; 2]>,
    pub position: Option<[f32; 2]>,
    pub maximized: bool,
    pub hidden: bool,
    pub sidebar_width: f32,
    pub expanded: Vec<String>,
}

#[derive(Serialize, Deserialize)]
struct Resume {
    version: u8,
    endpoint: String,
    selected: String,
    #[serde(default)]
    home: bool,
    discord: bool,
    layout: Layout,
    drafts: Vec<(String, String, Draft)>,
}
impl Resume {
    fn capture(s: &State, layout: Layout) -> Result<Self> {
        let mut drafts = vec![];
        let mut selection = s.settings.clone().take_staged();
        for ((i, id), draft) in &s.drafts {
            ensure!(!draft.writing);
            let mut d = draft.clone();
            if (i, id) == (&s.target.0, &s.target.1) && selection.is_some() {
                d.choices = selection.take();
            }
            if d.has_content() || !d.folder.is_empty() || d.choices.is_some() || d.retry.is_some() {
                drafts.push((
                    s.endpoints.get(*i).context("Unknown host")?.clone(),
                    id.clone(),
                    d,
                ));
            }
        }
        let endpoint = s.endpoints.get(s.target.0).cloned().unwrap_or_default();
        if let Some(choices) = selection {
            drafts.push((
                endpoint.clone(),
                s.target.1.clone(),
                Draft {
                    choices: Some(choices),
                    ..Default::default()
                },
            ));
        }
        Ok(Self {
            version: 1,
            endpoint,
            selected: s.target.1.clone(),
            home: s.home.open,
            discord: s.discord,
            layout,
            drafts,
        })
    }
    fn apply(&self, s: &mut State) -> Result<()> {
        ensure!(self.version == 1);
        let find = |key: &String| {
            s.endpoints
                .iter()
                .position(|e| e == key)
                .context("Host changed during restart")
        };
        if !self.endpoint.is_empty() {
            s.target = (find(&self.endpoint)?, String::new());
            s.library = library::Library::load(&self.endpoint);
            s.reopen = Some((self.selected.clone(), self.discord));
            s.home.open = self.home;
        }
        for (endpoint, id, draft) in &self.drafts {
            let i = find(endpoint)?;
            let mut d = draft.clone();
            if let Some(c) = &mut d.choices {
                c.machine = i;
            }
            s.drafts.insert((i, id.clone()), d);
        }
        Ok(())
    }
}

// Only a random nonce crosses the command line. Windows protects the temporary
// file for this user. The replacement atomically claims it after its first
// frame. If startup fails the original window retains the only live drafts.
struct Packet {
    path: PathBuf,
}
impl Packet {
    fn new(dir: &Path, state: &Resume) -> Result<(Self, String)> {
        let id = config::random()?;
        fs::create_dir_all(dir)?;
        let file = dir.join(format!("restart-{id}.sealed"));
        let sealed = config::seal(serde_json::to_vec(state)?)?;
        let mut f = fs::File::create_new(&file)?;
        let packet = Self { path: file };
        f.write_all(&sealed)?;
        f.sync_all()?;
        Ok((packet, id))
    }
    fn claimed(&self) -> bool {
        self.path.with_extension("opened").is_file()
    }
    // Only the existing foreground process can reliably pass focus to a
    // replacement launched through Explorer. Never bring back a background chat.
    fn focus_replacement(&self) {
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            GetForegroundWindow, GetWindowThreadProcessId, SetForegroundWindow,
        };
        let Ok(bytes) = fs::read(self.path.with_extension("focus")) else {
            return;
        };
        let Ok(pair) = <[u8; 12]>::try_from(bytes) else {
            return;
        };
        let pid = u32::from_le_bytes(pair[..4].try_into().unwrap());
        let hwnd =
            u64::from_le_bytes(pair[4..].try_into().unwrap()) as usize as *mut std::ffi::c_void;
        let (mut foreground, mut owner) = (0u32, 0u32);
        // SAFETY: User32 validates both handles and writes only the two PIDs.
        unsafe {
            GetWindowThreadProcessId(hwnd, &mut owner);
            GetWindowThreadProcessId(GetForegroundWindow(), &mut foreground);
            if owner != 0 && owner == pid && foreground == std::process::id() {
                SetForegroundWindow(hwnd);
            }
        }
    }
    fn cancel(&self) -> bool {
        // Race the new window's atomic rename. Exactly one side can succeed.
        fs::remove_file(&self.path).is_err() && self.claimed()
    }
}
impl Drop for Packet {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
        let _ = fs::remove_file(self.path.with_extension("opened"));
        let _ = fs::remove_file(self.path.with_extension("focus"));
    }
}
pub(super) struct Incoming {
    path: PathBuf,
    data: Resume,
}
impl Incoming {
    fn load(dir: &Path, key: &str) -> Result<Self> {
        ensure!(hex(key));
        let path = dir.join(format!("restart-{key}.sealed"));
        plain(&path, false)?;
        ensure!(path.metadata()?.modified()?.elapsed()?.as_secs() < 60);
        let data = serde_json::from_slice(&config::unseal(fs::read(&path)?)?)?;
        Ok(Self { path, data })
    }
    pub fn restore(&self, state: &mut State, desktop: &mut view::Desktop) -> Result<()> {
        self.data.apply(state)?;
        desktop.restore(&self.data.layout);
        Ok(())
    }
    pub fn layout(&self) -> &Layout {
        &self.data.layout
    }
    pub fn confirm(self, hwnd: u64) -> bool {
        let focus = self.path.with_extension("focus");
        if let Ok(mut f) = fs::File::create_new(&focus) {
            let _ = f
                .write_all(&std::process::id().to_le_bytes())
                .and_then(|_| f.write_all(&hwnd.to_le_bytes()));
        }
        let ok = fs::rename(&self.path, self.path.with_extension("opened")).is_ok();
        if !ok {
            let _ = fs::remove_file(focus);
        }
        ok
    }
}
pub(super) fn incoming() -> Result<Option<Incoming>> {
    let mut args = env::args().skip(1);
    if args.next().as_deref() != Some("--takeover") {
        return Ok(None);
    }
    let key = args.next().context("Missing handoff")?;
    Ok(Some(Incoming::load(&config::root()?, &key)?))
}

type Prepared = Result<PathBuf, &'static str>;

enum Stage {
    Idle,
    Preparing(Receiver<Prepared>, bool),
    Updating(Receiver<bool>, &'static str),
    Ready(PathBuf),
    Replacing(Packet, Receiver<bool>, Instant),
}

pub struct Updates {
    checkout: Option<Checkout>,
    current: Option<PathBuf>,
    stage: Stage,
    check: Instant,
    pub available: bool,
    success: Option<&'static str>,
    pub error: Option<&'static str>,
}
impl Default for Updates {
    fn default() -> Self {
        let current = env::current_exe().ok();
        Self {
            checkout: current.clone().and_then(Checkout::locate),
            current,
            stage: Stage::Idle,
            check: Instant::now(),
            available: false,
            success: None,
            error: None,
        }
    }
}
impl Updates {
    pub fn can_build(&self) -> bool {
        self.checkout.is_some()
    }
    pub fn busy(&self) -> bool {
        !matches!(self.stage, Stage::Idle)
    }
    pub fn replacing(&self) -> bool {
        matches!(self.stage, Stage::Replacing(..))
    }
    pub fn label(&self) -> &'static str {
        match self.stage {
            Stage::Updating(_, _) => "Checking source, testing changes and updating…",
            Stage::Idle if self.success.is_some() => self.success.unwrap(),
            Stage::Preparing(_, true) => "Building and testing…",
            Stage::Preparing(_, false) => "Checking the client…",
            Stage::Ready(_) => WAIT,
            Stage::Replacing(..) => "Reopening your session…",
            Stage::Idle if self.available => "Client update ready",
            Stage::Idle => "Restarts only this window. Active turns keep running.",
        }
    }
    pub fn update_host(&mut self, ctx: &Context, part: &'static str) {
        if self.busy() {
            return;
        }
        let Some(c) = self.checkout.clone() else {
            return;
        };
        let (tx, rx) = mpsc::channel();
        self.error = None;
        self.success = None;
        self.stage = Stage::Updating(rx, part);
        let wake = ctx.clone();
        std::thread::spawn(move || {
            let script = c.root.join("scripts/update-components.ps1");
            let ok = plain(&script, false).and_then(|_| {
                let result = hidden(r"WindowsPowerShell\v1.0\powershell.exe")?
                    .current_dir(&c.root)
                    .args([
                        "-NoProfile",
                        "-NonInteractive",
                        "-ExecutionPolicy",
                        "RemoteSigned",
                        "-File",
                    ])
                    .arg(script)
                    .arg(part)
                    .status()?;
                ensure!(result.success());
                Ok(())
            });
            let _ = tx.send(ok.is_ok());
            wake.request_repaint();
        });
    }
    pub fn request(&mut self, ctx: &Context, build: bool) {
        if self.busy() {
            return;
        }
        let checkout = self.checkout.clone();
        let current = self.current.clone();
        let (tx, rx) = mpsc::channel();
        let wake = ctx.clone();
        self.error = None;
        self.success = None;
        self.stage = Stage::Preparing(rx, build);
        std::thread::spawn(move || {
            let prepare = || -> Prepared {
                if build {
                    checkout
                        .as_ref()
                        .ok_or(BUILD_FAILED)?
                        .build()
                        .map_err(|_| BUILD_FAILED)?;
                }
                match checkout {
                    Some(c) if build || c.cache().join("status.json").exists() => {
                        c.verified().map_err(|_| CHECK_FAILED)
                    }
                    _ => current.ok_or(CHECK_FAILED),
                }
            };
            let _ = tx.send(prepare());
            wake.request_repaint();
        });
    }
    fn begin(&mut self, ctx: &Context, exe: PathBuf, packet: Packet, id: String) {
        let (tx, rx) = mpsc::channel();
        self.stage = Stage::Replacing(packet, rx, Instant::now());
        let wake = ctx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(launch(&exe, &format!("--takeover {id}")).is_ok());
            wake.request_repaint();
        });
        ctx.request_repaint_after(Duration::from_millis(100));
    }
    // Called on the UI thread. Wait only for outstanding send/stop receipts
    // and an open name editor, never for the host's running agent.
    pub fn tick(
        &mut self,
        ctx: &Context,
        state: &State,
        layout: impl FnOnce() -> Layout,
        editing: bool,
    ) -> bool {
        if !cfg!(test) && self.check <= Instant::now() && !self.busy() {
            self.check = Instant::now() + Duration::from_secs(12);
            self.available = self
                .checkout
                .as_ref()
                .is_some_and(|c| c.path().is_ok_and(|path| path != c.current));
        }
        if let Stage::Updating(rx, part) = &self.stage {
            let part = *part;
            let ok = match rx.try_recv() {
                Err(TryRecvError::Empty) => return false,
                Ok(true) => true,
                _ => false,
            };
            self.stage = Stage::Idle;
            self.check = Instant::now();
            if !ok {
                self.error =
                    Some("Update unconfirmed. Check desktop.cmd Status and the build report.");
            } else if part == "All"
                && self
                    .checkout
                    .as_ref()
                    .is_some_and(|c| c.path().is_ok_and(|p| p != c.current))
            {
                self.request(ctx, false);
            } else {
                self.success = Some(match part {
                    "Runners" => "New turns use the selected build.",
                    "Discord" => "Discord gateway online.",
                    "Scheduler" => "Scheduler online.",
                    "API" => "Session API online.",
                    _ => "Local components are up to date.",
                });
            }
        }
        if let Stage::Preparing(rx, _) = &self.stage {
            match rx.try_recv() {
                Ok(Ok(exe)) => self.stage = Stage::Ready(exe),
                Err(TryRecvError::Empty) => return false,
                result => {
                    self.error = Some(result.ok().and_then(Result::err).unwrap_or(CHECK_FAILED));
                    self.stage = Stage::Idle;
                }
            }
        }
        if let Stage::Ready(path) = &self.stage
            && !editing
            && !state.drafts.values().any(|d| d.writing)
        {
            let create = || Packet::new(&config::root()?, &Resume::capture(state, layout())?);
            match create() {
                Ok((packet, id)) => self.begin(ctx, path.clone(), packet, id),
                Err(_) => {
                    self.stage = Stage::Idle;
                    self.error = Some("Couldn’t protect the unsent drafts. Restart canceled.");
                }
            }
        }
        if let Stage::Replacing(packet, launched, start) = &self.stage {
            if packet.claimed() {
                packet.focus_replacement();
                return true;
            }
            if start.elapsed() > Duration::from_secs(25) || matches!(launched.try_recv(), Ok(false))
            {
                if packet.cancel() {
                    return true;
                }
                self.stage = Stage::Idle;
                self.error = Some(START_FAILED);
            } else {
                ctx.request_repaint_after(Duration::from_millis(80));
            }
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::fixture;
    fn state() -> State {
        let (mut s, _) = fixture();
        s.endpoints = vec![
            "https://first.invalid/".into(),
            "https://second.invalid/".into(),
        ];
        s.history.owned = true;
        s.history.state = "Running".into();
        s
    }
    #[test]
    fn live_restart_restores_selection_drafts_retry_and_settings_without_sending() -> Result<()> {
        let mut source = state();
        source.discord = true;
        let draft = source.draft();
        draft.text = "first draft for testing".into();
        draft.retry = Some((
            history::Message::outgoing(draft.text.clone(), "nonce", "Sending"),
            "nonce".into(),
        ));
        source.drafts.entry((1, NEW.into())).or_default().text = "second draft".into();
        source.drafts.entry((0, NEW.into())).or_default().folder = "Design".into();
        let picture = crate::pictures::Upload::rgba(2, 1, &[255; 8])?;
        source
            .drafts
            .entry((1, "photo".into()))
            .or_default()
            .images
            .push(picture.clone());
        source.settings.choose(view::EFFORT, 1);
        let save = Resume::capture(&source, Layout::default())?;
        let dir = tempfile::tempdir()?;
        let (packet, key) = Packet::new(dir.path(), &save)?;
        assert!(
            !fs::read(&packet.path)?
                .windows(11)
                .any(|w| w == b"first draft")
        );
        let next = Incoming::load(dir.path(), &key)?;
        assert!(!packet.claimed());
        let (mut s, mut rx) = fixture();
        s.target = (0, String::new());
        s.settings = Default::default();
        s.sessions.clear();
        s.endpoints = source.endpoints.iter().rev().cloned().collect();
        next.data.apply(&mut s)?;
        assert!(rx.try_recv().is_err());
        s.refresh();
        s.reply((
            rx.try_recv()?,
            Some(json!({"catalog":source.catalog,"sessions":source.sessions})),
        ));
        let read = rx.try_recv()?;
        assert_eq!(read.body["op"], "read");
        assert_eq!(read.body["source"], "discord");
        assert_eq!(s.target, (1, "linked:0".into()));
        assert_eq!(s.settings.label(view::EFFORT), "low effort");
        assert_eq!(s.draft().text, "first draft for testing");
        assert_eq!(s.draft().retry.as_ref().unwrap().1, "nonce");
        assert_eq!(s.drafts[&(0, NEW.into())].text, "second draft");
        assert_eq!(s.drafts[&(1, NEW.into())].folder, "Design");
        assert!(s.drafts[&(0, "photo".into())].images == vec![picture]);
        assert!(rx.try_recv().is_err());
        assert!(next.confirm(123));
        let focus = packet.path.with_extension("focus");
        assert_eq!(&fs::read(&focus)?[4..], &123u64.to_le_bytes());
        assert!(packet.claimed());
        assert!(Incoming::load(dir.path(), &key).is_err());
        drop(packet);
        assert_eq!(fs::read_dir(dir.path())?.count(), 0);
        Ok(())
    }

    #[test]
    fn switching_windows_never_abandons_an_inflight_receipt_or_lost_draft() -> Result<()> {
        let mut s = state();
        s.draft().writing = true;
        let mut update = Updates {
            stage: Stage::Ready("not-launched.exe".into()),
            ..Default::default()
        };
        assert!(!update.tick(&Context::default(), &s, || panic!("receipt pending"), false));
        assert!(Resume::capture(&s, Layout::default()).is_err());
        s.draft().writing = false;
        assert!(!update.tick(&Context::default(), &s, || panic!("in editor"), true));
        s.draft().text = "preserve".into();
        let dir = tempfile::tempdir()?;
        let (packet, key) = Packet::new(dir.path(), &Resume::capture(&s, Layout::default())?)?;
        let late = Incoming::load(dir.path(), &key)?;
        let (tx, rx) = mpsc::channel();
        tx.send(false)?;
        update.stage = Stage::Replacing(packet, rx, Instant::now());
        assert!(!update.tick(&Context::default(), &s, Layout::default, false));
        assert_eq!(update.error, Some(START_FAILED));
        assert!(!late.confirm(456));
        assert_eq!(s.draft().text, "preserve");
        assert_eq!(fs::read_dir(dir.path())?.count(), 0);
        assert!(Incoming::load(dir.path(), "../../not-a-ticket").is_err());
        Ok(())
    }
    #[test]
    fn api_update_keeps_the_window_and_draft() {
        let mut s = state();
        s.draft().text = "unsent".into();
        let (tx, rx) = mpsc::channel();
        let mut u = Updates {
            stage: Stage::Updating(rx, "API"),
            ..Default::default()
        };
        assert!(u.busy());
        tx.send(true).unwrap();
        assert!(!u.tick(&Context::default(), &s, || panic!("window handoff"), false));
        assert!(!u.busy());
        assert_eq!(s.draft().text, "unsent");
        assert_eq!(u.label(), "Session API online.");
    }

    #[test]
    fn launch_path_requires_a_verified_version_in_the_local_checkout() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let root = tmp.path();
        fs::create_dir_all(root.join("native/client"))?;
        fs::create_dir_all(root.join("native/target/desktop"))?;
        fs::write(root.join("build.cmd"), b"")?;
        fs::write(root.join("native/client/Cargo.toml"), b"")?;
        let c = Checkout::locate(root.join("native/target/release").join(EXE)).unwrap();
        let dir = c.cache();
        let source = "1".repeat(64);
        let hash = format!("{:x}", Sha256::digest(b"tested"));
        let exe = dir.join(&hash).join(EXE);
        fs::create_dir(dir.join(&hash))?;
        fs::write(&exe, b"tested")?;
        let publish = |state: &str, key: &str| {
            fs::write(
                dir.join("status.json"),
                json!({"state":state,"source":source,"client":key}).to_string(),
            )
        };
        publish("failed", &hash)?;
        assert!(c.verified().is_err());
        publish("ready", "../release")?;
        assert!(c.verified().is_err());
        publish("ready", &hash)?;
        assert_eq!(c.verified()?, exe);
        fs::write(&exe, b"changed")?;
        assert!(c.verified().is_err());
        Ok(())
    }
}
