//! Prepare isolated snapshots, publish complete binaries, verify on every launch.
use super::*;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::io::{Read, Seek, SeekFrom};
use std::path::Component;

const WORKER: &str = "nightwire.exe";
const SUPERVISOR: &str = "nightwire-supervisor.exe";
const BRIDGE: &str = "nightwire/koji_bridge.py";
const FILES: [&str; 2] = [WORKER, SUPERVISOR];

fn check(path: &Path, dir: bool) -> io::Result<()> {
    let m = fs::symlink_metadata(path)?;
    if m.file_attributes() & 0x400 != 0 || if dir { !m.is_dir() } else { !m.is_file() } {
        return Err(invalid());
    }
    Ok(())
}
fn sha(path: &Path) -> io::Result<String> {
    check(path, false)?;
    let mut h = Sha256::new();
    io::copy(&mut File::open(path)?, &mut h)?;
    Ok(format!("{:x}", h.finalize()))
}
fn manifest(root: &Path) -> io::Result<Value> {
    check(root, true)?;

    let mut hashes = json!({});
    for f in FILES {
        hashes[f] = json!(sha(&root.join(f))?);
    }
    // Verify old three-file manifests on rollback, including the original bridge.
    if root.join("nightwire").try_exists()? {
        check(&root.join("nightwire"), true)?;
        hashes[BRIDGE] = json!(sha(&root.join(BRIDGE))?);
    }
    Ok(hashes)
}
fn selected(s: &str) -> bool {
    let Some(relative) = s.strip_prefix("native/") else {
        return false;
    };
    matches!(relative, "Cargo.toml" | "Cargo.lock")
        || relative.split_once('/').is_some_and(|(part, rest)| {
            !matches!(part, "target" | ".git")
                && (rest == "Cargo.toml"
                    || rest == "build.rs"
                    || rest.starts_with("src/")
                    || rest.starts_with("tests/"))
        })
}
fn root_path(s: &str) -> io::Result<&Path> {
    let p = Path::new(s);
    if s.contains([':', '\\'])
        || s.split('/')
            .any(|part| part.is_empty() || part.ends_with(['.', ' ']))
        || !p
            .components()
            .all(|part| matches!(part, Component::Normal(_)))
    {
        return Err(invalid());
    }
    Ok(p)
}
fn local(root: &Path, dir: &Path, files: &mut BTreeMap<String, Vec<u8>>) -> io::Result<()> {
    check(dir, true)?;
    for f in fs::read_dir(dir)? {
        let f = f?;
        let path = f.path();
        let name = path
            .strip_prefix(root)
            .map_err(|_| invalid())?
            .to_str()
            .ok_or_else(invalid)?
            .replace('\\', "/");
        if name == "native/target" || name.ends_with("/.git") || name.ends_with("/__pycache__") {
            continue;
        }
        if f.file_type()?.is_dir() {
            local(root, &path, files)?;
        } else if selected(&name) {
            check(&path, false)?;
            files.insert(name, fs::read(path)?);
        }
    }
    Ok(())
}
fn official(url: &str) -> bool {
    [
        "https://github.com/",
        "git@github.com:",
        "ssh://git@github.com/",
    ]
    .iter()
    .any(|prefix| {
        url.strip_prefix(prefix)
            .is_some_and(|repo| matches!(repo, "jx3yang/nightwire" | "jx3yang/nightwire.git"))
    })
}
fn object_id(s: &str) -> bool {
    (s.len() == 40 || s.len() == 64) && s.bytes().all(|c| c.is_ascii_hexdigit())
}
fn text(bytes: Vec<u8>) -> io::Result<String> {
    Ok(String::from_utf8(bytes)
        .map_err(|_| invalid())?
        .trim()
        .to_string())
}

impl App {
    pub(super) fn release(&self, name: &Value) -> io::Result<PathBuf> {
        let name = name.as_str().ok_or_else(invalid)?;
        if name.is_empty() || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
            return Err(invalid());
        }
        let releases = self.runtime.join("releases");
        check(&releases, true)?;
        let root = releases.join(name);
        let hashes = manifest(&root)?;
        check(&root.join("native.json"), false)?;
        if hashes != read(&root.join("native.json"))? {
            return Err(invalid());
        }
        Ok(root)
    }

    pub(super) fn publish(&self, label: &str, bin: &Path) -> io::Result<Value> {
        let releases = self.runtime.join("releases");
        fs::create_dir_all(&releases)?;
        check(&releases, true)?;
        let stage = Builder::new().prefix(".stage-").tempdir_in(&releases)?;
        let unique = stage.path().file_name().unwrap().to_string_lossy();
        let name = format!("{label}-{}", unique.trim_start_matches(".stage-"));
        let root = stage.path();
        // A legacy fixed launcher checks for this path before delegating.
        // Only delegated supervisors need the zero-byte compatibility marker.
        if env::var_os("NIGHTWIRE_DELEGATED").is_some() {
            fs::create_dir(root.join("nightwire"))?;
            File::create(root.join(BRIDGE))?;
        }
        for file in FILES {
            let src = bin.join(file);
            check(&src, false)?;
            fs::copy(src, root.join(file))?;
        }
        fs::write(
            root.join("native.json"),
            serde_json::to_vec(&manifest(root)?)?,
        )?;
        fs::rename(root, releases.join(&name))?;
        Ok(json!(name))
    }

    pub(super) fn install(&self, dir: &Path) -> io::Result<()> {
        if self.worker.is_some() {
            return Err(invalid());
        }
        fs::create_dir_all(&self.runtime)?;
        check(&self.runtime, true)?;
        let _lock = lock(&self.runtime)?;
        let mut state = if self.state_path().try_exists()? {
            let state = read(&self.state_path())?;
            if !state.is_object() {
                return Err(invalid());
            }
            state
        } else {
            json!({})
        };
        let previous = self
            .release(&state["current"])
            .ok()
            .map(|_| state["current"].clone());
        if previous.is_none() && !state["current"].is_null() {
            let backup = self.runtime.join("state.before-native.json");
            if !backup.try_exists()? {
                fs::copy(self.state_path(), backup)?;
            }
        }
        let target = self.publish("installed", dir)?;
        self.release(&target)?;
        state["migrated_from"] = state["current"].clone();
        state["previous"] = match previous {
            Some(name) => name,
            None => self.publish("baseline", dir)?,
        };
        state["current"] = target;
        state["pending"] = Value::Null;
        self.save(&state)
    }

    fn run_child(&self, cmd: &mut Command) -> io::Result<()> {
        let job = Job::new()?;
        let mut child = job.spawn(cmd)?;
        loop {
            if let Some(status) = child.try_wait()? {
                if status.success() {
                    return Ok(());
                }
                return Err(Error::other("release command failed"));
            }
            if self.stopped() {
                return Err(ErrorKind::Interrupted.into());
            }
            sleep(Duration::from_millis(60));
        }
    }

    fn git(&self, args: &[&str], input: &[u8]) -> io::Result<Vec<u8>> {
        let mut cmd = command(Path::new("git.exe"), &self.source);
        let mut stdin = tempfile::tempfile()?;
        stdin.write_all(input)?;
        stdin.rewind()?;
        let mut stdout = tempfile::tempfile()?;
        cmd.args(["-c", "core.hooksPath=NUL", "-c", "core.fsmonitor=false"])
            .args(args)
            .env("GIT_TERMINAL_PROMPT", "0")
            .stdin(stdin)
            .stdout(stdout.try_clone()?);
        self.run_child(&mut cmd)?;
        stdout.seek(SeekFrom::Start(0))?;
        let mut result = vec![];
        stdout.read_to_end(&mut result)?;
        Ok(result)
    }

    fn fetch(&self) -> io::Result<String> {
        let git = |args: &[&str]| text(self.git(args, &[])?);
        let url = git(&["remote", "get-url", "origin"])?;
        if !official(&url)
            || !git(&[
                "status",
                "--porcelain",
                "--untracked-files=all",
                "--",
                "native",
            ])?
            .is_empty()
        {
            return Err(invalid());
        }
        let tracking = "refs/remotes/origin/main";
        let prior = git(&["for-each-ref", "--format=%(objectname)", tracking])?;
        let unique = Builder::new().prefix("fetch-").tempdir_in(&self.runtime)?;
        let reference = format!(
            "refs/nightwire/{}",
            unique.path().file_name().unwrap().to_string_lossy()
        );
        git(&[
            "fetch",
            "--no-tags",
            "--no-write-fetch-head",
            "--no-recurse-submodules",
            "--refmap=",
            &url,
            &format!("refs/heads/main:{reference}"),
        ])?;
        let result = (|| {
            let id = git(&["rev-parse", &reference])?;
            if !object_id(&id) {
                return Err(invalid());
            }
            for base in ["HEAD", &prior] {
                if !base.is_empty() {
                    git(&["merge-base", "--is-ancestor", base, &id])?;
                }
            }
            git(&["update-ref", tracking, &id, &prior])?;
            Ok(id)
        })();
        let _ = git(&["update-ref", "-d", &reference]);
        result
    }

    fn tree(&self, id: &str) -> io::Result<BTreeMap<String, Vec<u8>>> {
        if !object_id(id) {
            return Err(invalid());
        }
        let records = self.git(&["ls-tree", "-rz", id, "--", "native"], &[])?;
        let mut wanted = vec![];
        let mut input = String::new();
        for entry in records.split(|b| *b == 0).filter(|s| !s.is_empty()) {
            let (meta, name) = std::str::from_utf8(entry)
                .map_err(|_| invalid())?
                .split_once('\t')
                .ok_or_else(invalid)?;
            if !selected(name) {
                continue;
            }
            let mut fields = meta.split_whitespace();
            if !matches!(fields.next(), Some("100644" | "100755")) || fields.next() != Some("blob")
            {
                return Err(invalid());
            }
            let hash = fields.next().filter(|h| object_id(h)).ok_or_else(invalid)?;
            input.push_str(hash);
            input.push('\n');
            wanted.push((name, hash));
        }
        let batch = self.git(&["cat-file", "--batch"], input.as_bytes())?;
        let mut raw = batch.as_slice();
        let mut files = BTreeMap::new();
        for (name, hash) in wanted {
            let (header, rest) =
                raw.split_at(raw.iter().position(|b| *b == b'\n').ok_or_else(invalid)?);
            let size: usize = std::str::from_utf8(header)
                .map_err(|_| invalid())?
                .strip_prefix(&format!("{hash} blob "))
                .ok_or_else(invalid)?
                .parse()
                .map_err(|_| invalid())?;
            let (bytes, rest) = rest[1..].split_at_checked(size).ok_or_else(invalid)?;
            files.insert(name.to_owned(), bytes.to_vec());
            raw = rest.strip_prefix(b"\n").ok_or_else(invalid)?;
        }
        Ok(files)
    }

    pub(super) fn stage(&self, mode: &str) -> io::Result<()> {
        if self.worker.is_some() {
            return Err(invalid());
        }
        fs::create_dir_all(&self.runtime)?;
        check(&self.runtime, true)?;
        let _lock = lock(&self.runtime)?;
        let name = self.build(mode)?;
        self.release(&name)?;
        self.log(&format!("Rehearsal passed for {name}"));
        Ok(())
    }
    pub(super) fn build(&self, mode: &str) -> io::Result<Value> {
        let (files, label) = match mode {
            "remote" => {
                let id = self.fetch()?;
                (self.tree(&id)?, format!("remote-{}", &id[..12]))
            }
            "local" => {
                let mut files = BTreeMap::new();
                local(&self.source, &self.source.join("native"), &mut files)?;

                (files, "local".to_owned())
            }
            _ => return Err(invalid()),
        };
        let tmp = Builder::new().prefix("nw-").tempdir_in(&self.runtime)?;
        for (name, body) in &files {
            let dest = tmp.path().join(root_path(name)?);
            fs::create_dir_all(dest.parent().unwrap())?;
            File::create_new(dest)?.write_all(body)?;
        }
        let tools = self.source.parent().ok_or_else(invalid)?.join(".tools");
        let bundled = tools.join("cargo/bin/cargo.exe");
        let cargo = if bundled.is_file() {
            bundled
        } else {
            PathBuf::from("cargo.exe")
        };
        let target = self.source.join("native/target");
        fs::create_dir_all(&target)?;
        check(&target, true)?;
        let binaries = tmp.path().join("bin");
        fs::create_dir(&binaries)?;
        for action in ["build", "test"] {
            let mut cmd = command(&cargo, &tmp.path().join("native"));
            cmd.args([action, "--workspace", "--release", "--locked"])
                .env("CARGO_TARGET_DIR", &target);
            if cargo.is_absolute() {
                let mut dirs = vec![tools.join("cargo/bin")];
                dirs.extend(env::split_paths(&env::var_os("PATH").unwrap_or_default()));
                cmd.env("PATH", env::join_paths(dirs).map_err(|_| invalid())?)
                    .env("CARGO_HOME", tools.join("cargo"))
                    .env("RUSTUP_HOME", tools.join("rustup"));
            }
            let mut messages = tempfile::tempfile()?;
            if action == "build" {
                cmd.arg("--message-format=json")
                    .stdout(messages.try_clone()?);
            }
            self.log(&format!("Starting native release {action}"));
            self.run_child(&mut cmd)?;
            if action == "build" {
                messages.rewind()?;
                let mut data = String::new();
                messages.read_to_string(&mut data)?;
                for line in data.lines() {
                    let artifact: Value = serde_json::from_str(line)?;
                    if artifact["reason"] != "compiler-artifact" {
                        continue;
                    }
                    if let Some(exe) = artifact["executable"].as_str() {
                        let exe = Path::new(exe);
                        for file in [WORKER, SUPERVISOR] {
                            if exe.file_name() == Some(std::ffi::OsStr::new(file)) {
                                check(exe, false)?;
                                fs::copy(exe, binaries.join(file))?;
                            }
                        }
                    }
                }
                for file in [WORKER, SUPERVISOR] {
                    check(&binaries.join(file), false)?;
                }
            }
        }
        for (name, body) in files {
            if fs::read(tmp.path().join(name))? != body {
                return Err(invalid());
            }
        }
        self.publish(&label, &binaries)
    }

    // Windows cannot replace a running image. At next startup the fixed
    // launcher forwards to the verified supervisor bundled with the release.
    pub(super) fn delegate(&self) -> io::Result<bool> {
        if self.worker.is_some() || env::var_os("NIGHTWIRE_DELEGATED").is_some() {
            return Ok(false);
        }
        let Ok(state) = read(&self.state_path()) else {
            return Ok(false);
        };
        let Ok(root) = self.release(&state["current"]) else {
            return Ok(false);
        };
        let path = root.join(SUPERVISOR);
        if sha(&path)? == sha(&env::current_exe()?)? {
            return Ok(false);
        }
        let mut cmd = command(&path, &root);
        cmd.arg("--config")
            .arg(&self.config)
            .arg("--source")
            .arg(&self.source)
            .env("NIGHTWIRE_DELEGATED", "1");
        let job = Job::new()?;
        if !job.spawn(&mut cmd)?.wait()?.success() {
            return Err(Error::other("supervisor failed"));
        }
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn legacy_rollback_still_checks_bridge_hash() -> io::Result<()> {
        let tmp = tempfile::tempdir()?;
        let root = tmp.path();
        for f in FILES {
            fs::write(root.join(f), f)?;
        }
        assert!(manifest(root)?.get(BRIDGE).is_none());
        fs::create_dir(root.join("nightwire"))?;
        fs::write(root.join(BRIDGE), "legacy")?;
        let old = manifest(root)?;
        fs::write(root.join(BRIDGE), "")?;
        assert_ne!(manifest(root)?, old);
        Ok(())
    }
    #[test]
    fn remote_and_path_validation() {
        assert!(official("https://github.com/jx3yang/nightwire.git"));
        assert!(official("git@github.com:jx3yang/nightwire"));
        assert!(!official("https://github.com/jx3yang/nightwire.git?wrong"));
        assert!(root_path("native/worker/src/test.png").is_ok());
        assert!(root_path("native/../../x").is_err());
        assert!(root_path("native/worker/src/data.rs:alt").is_err());
        assert!(root_path("C:/file").is_err());
    }
    #[test]
    fn snapshot_has_only_declared_build_inputs() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path();
        let app = App {
            source: root.into(),
            config: root.join("config.toml"),
            runtime: root.join("runtime"),
            worker: None,
        };
        for name in [
            "native/worker/src/icon.png",
            "native/worker/Cargo.toml",
            "native/Cargo.lock",
            "native/supervisor/tests/fixtures/foo.rs",
            BRIDGE,
            "native/target/skip",
            "token",
        ] {
            let path = root.join(name);
            fs::create_dir_all(path.parent().unwrap())?;
            fs::write(path, [0, 13, 10, 255])?;
        }
        app.git(&["init", "-q"], &[])?;
        app.git(&["add", "-f", "."], &[])?;
        let tree = text(app.git(&["write-tree"], &[])?)?;
        let files = app.tree(&tree)?;
        assert_eq!(files.len(), 4);
        assert_eq!(files["native/worker/src/icon.png"], [0, 13, 10, 255]);
        assert!(!files.contains_key(BRIDGE));
        let mut local_files = BTreeMap::new();
        local(root, &root.join("native"), &mut local_files)?;

        assert_eq!(files, local_files);
        Ok(())
    }
}
