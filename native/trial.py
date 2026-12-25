"""Offline Windows release rehearsal. A stub speaks the supervisor protocol without Discord."""

import argparse
import hashlib
import importlib.util
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[1]

STUB = r"""
use std::{env, fs, process, thread::sleep, time::Duration, path::PathBuf};
fn main() {
    let dir = PathBuf::from(env::var_os("NIGHTWIRE_CONTROL").unwrap());
    assert_eq!(env::args_os().nth(1).unwrap(), "--config");
    let cfg = PathBuf::from(env::args_os().nth(2).unwrap());
    assert_eq!(cfg.parent(),dir.parent().unwrap().parent());
    fs::write(dir.join("ready"), "").unwrap();
    for _ in 0..500 {
        if dir.join("accepted").exists() {
            let observed=dir.parent().unwrap().join("observed");
            if observed.exists() { return; }
            fs::write(observed, "accepted").unwrap();
            fs::write(dir.join("request.json"),
              r#"{"action":"restart","guild_id":1,"owner_id":2,"channel_id":3}"#).unwrap();
            process::exit(75);
        }
        sleep(Duration::from_millis(20));
    }
    panic!("acceptance missing");
}
"""


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--launcher", type=Path, default=ROOT)
    parser.add_argument("--full-tests", action="store_true")
    args = parser.parse_args()
    sys.path.insert(0, str(args.launcher.resolve(strict=True)))
    import releases
    import supervisor
    from nightwire import private

    spec = importlib.util.spec_from_file_location("bootstrap", ROOT / "nightwire/native_boot.py")
    bootstrap = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(bootstrap)
    with tempfile.TemporaryDirectory() as tmp:
        base = Path(tmp).resolve()
        checkout = base / "source"
        profile = base / "profile"
        private.private_dir(profile)
        config = profile / "config.toml"
        with private.create(config) as f:
            f.write("owner_id=10000000000000000\nguild_id=20000000000000000\n"
                    "channel_id=30000000000000000\n")
        for name in ("sessions.sqlite", "token"):
            with private.create(profile / name) as f:
                f.write("unused")
        subprocess.run(["git", "clone", "--local", "--no-checkout", "--quiet", ROOT, checkout],
                       check=True)
        for name, data in releases._files(ROOT, "", "local"):
            if name.startswith("tests/") and not args.full_tests:
                continue
            path = checkout / name
            path.parent.mkdir(exist_ok=True, parents=True)
            path.write_bytes(data)
        if not args.full_tests:
            (checkout / "tests").mkdir()
            (checkout / "tests/__init__.py").touch()
            shutil.copyfile(ROOT / "tests/test_native_boot.py", checkout / "tests/test_native_boot.py")
        src = checkout / "native/worker/src/main.rs"
        src.parent.mkdir(parents=True)
        src.write_text(STUB)
        (src.parents[1] / "Cargo.toml").touch()
        for name in ("Cargo.toml", "Cargo.lock"):
            (checkout / "native" / name).touch()
        exe = base / "stub.exe"
        env = os.environ.copy()
        rustc = shutil.which("rustc")
        if not rustc:
            tools = ROOT.parent / ".tools"
            rustc = tools / "cargo/bin/rustc.exe"
            env.update(RUSTUP_HOME=str(tools / "rustup"), CARGO_HOME=str(tools / "cargo"))
        subprocess.run([rustc, src, "-o", exe], env=env, check=True, cwd=base)
        data = exe.read_bytes()
        checksum = hashlib.sha256(data).hexdigest()
        native = bootstrap.digest(bootstrap.local_files(checkout))
        bootstrap.publish(checkout / bootstrap.CACHE / f"{checksum}.exe", data)
        (checkout / "nightwire/native_build.py").write_text(
            f'SOURCE_SHA256 = "{native}"\nBINARY_SHA256 = "{checksum}"\n'
        )
        # Freeze this disposable fixture as a Git tree. No branch or remote is changed.
        subprocess.run(["git", "add", "-A"], cwd=checkout, check=True)
        tree = subprocess.check_output(["git", "write-tree"], cwd=checkout).decode().strip()
        supervisor_instance = supervisor.Supervisor(checkout, config, probation=.2, interval=.05)
        runtime = profile / "runtime"
        runtime.mkdir()
        with patch.object(releases, "_fetch", return_value=tree):
            target, notice = supervisor_instance.prepare(
                dict(action="update", owner_id=2, guild_id=1, channel_id=3)
            )
        assert not (supervisor_instance.releases / target / "native").exists()
        healthy, code, request, _ = supervisor_instance.boot(target, notice)
        assert healthy and code == 75 and request["action"] == "restart", (healthy, code)
        # Verify that restarts use the released executable after cache removal.
        (checkout / bootstrap.CACHE / f"{checksum}.exe").unlink()
        healthy, code, _, _ = supervisor_instance.boot(target, None)
        assert healthy and code == 0
        print("Offline native trial passed: staged Git tree, startup, restart request, pinned restart.")


if __name__ == "__main__":
    main()
