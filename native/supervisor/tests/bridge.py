"""Exercise the Python-release bridge without touching Discord or a real configuration."""
import hashlib
import json
import subprocess
import tempfile
import unittest
import venv
from pathlib import Path


class Bridge(unittest.TestCase):
    def test_failed_build_and_rollback(self):
        exe = Path(__file__).resolve().parents[2] / "target/release/nightwire-supervisor.exe"
        with tempfile.TemporaryDirectory() as tmp:
            source = Path(tmp).resolve()
            config = source / "config.toml"
            config.touch()
            runtime = source / "runtime"
            for release in ("old", "current"):
                root = runtime / "releases" / release
                venv.EnvBuilder(with_pip=False).create(root / ".venv")
                package = root / "nightwire"
                package.mkdir()
                (package / "__init__.py").touch()
                (package / "__main__.py").write_text(WORKER)
            venv.EnvBuilder(with_pip=False).create(source / ".venv")
            launcher = runtime / "launcher"
            launcher.mkdir()
            (launcher / "releases.py").write_text("def build(*args): raise ValueError()")
            state = runtime / "state.json"
            state.write_text(json.dumps(dict(current="current", previous="old")))
            subprocess.run(
                [exe, "--source", source, "--config", config], check=True, timeout=45,
                creationflags=subprocess.CREATE_NO_WINDOW,
            )
            data = json.loads(state.read_text())
            self.assertEqual(data["current"], "old")
            self.assertEqual(data["previous"], "current")
            self.assertIsNone(data["pending"])
            self.assertTrue((runtime / "done").exists())

    def test_invalid_pin_rolls_back_then_native_worker_starts_directly(self):
        native = Path(__file__).resolve().parents[2]
        exe = native / "target/release/nightwire-supervisor.exe"
        with tempfile.TemporaryDirectory(prefix="worker bridge ") as tmp:
            source = Path(tmp).resolve()
            config = source / "config.toml"
            config.touch()
            runtime = source / "runtime"
            launcher = runtime / "launcher"
            launcher.mkdir(parents=True)
            venv.EnvBuilder(with_pip=False).create(source / ".venv")
            (launcher / "releases.py").write_text(
                "def build(source, releases, mode):\n"
                "    assert mode == 'local'\n"
                "    return releases / ('good' if (source/'retry').exists() else 'bad')\n"
            )
            stub = source / "worker.rs"
            stub.write_text(DIRECT)
            binary = source / "native.exe"
            subprocess.run(["rustc", "--edition=2024", stub, "-o", binary], check=True)
            data = binary.read_bytes()
            for name in ("old", "bad", "good"):
                release = runtime / "releases" / name
                package = release / "nightwire"
                package.mkdir(parents=True)
                venv.EnvBuilder(with_pip=False).create(release / ".venv")
                (package / "__init__.py").touch()
                if name == "old":
                    (package / "__main__.py").write_text(LEGACY)
                    continue
                (package / "__main__.py").write_text("raise AssertionError('waiting wrapper launched')")
                (package / "config.py").write_text("def load(path): assert path.is_file()")
                (package / "private.py").write_text("def is_private(path): return path.name in ('token', 'sessions.sqlite')")
                (package / "native_boot.py").write_bytes((native.parent / "nightwire/native_boot.py").read_bytes())
                (package / "native_build.py").write_text(
                    "SOURCE_SHA256 = 'unused'\nBINARY_SHA256 = " + repr(hashlib.sha256(data).hexdigest())
                )
                (release / "nightwire.exe").write_bytes(data if name == "good" else data + b"broken")
            state = runtime / "state.json"
            state.write_text(json.dumps(dict(current="old", previous=None)))
            subprocess.run(
                [exe, "--source", source, "--config", config], check=True, timeout=55,
                creationflags=subprocess.CREATE_NO_WINDOW,
            )
            self.assertTrue((source / "retry").is_file())
            self.assertTrue((source / "completed").is_file())
            data = json.loads(state.read_text())
            self.assertEqual(data["current"], "old")
            self.assertEqual(data["previous"], "good")
            self.assertIsNone(data["pending"])


DIRECT = r"""
use std::{env,fs,path::PathBuf,thread::sleep,time::Duration};
fn main() {
    assert_eq!(env::var("NIGHTWIRE_TRIAL").unwrap(), "1");
    assert_eq!(env::var("NIGHTWIRE_RELEASE").unwrap(), "good");
    assert_eq!(env::var("NIGHTWIRE_PREVIOUS").unwrap(), "old");
    let source = PathBuf::from(env::var_os("NIGHTWIRE_SOURCE").unwrap());
    assert_eq!(env::current_dir().unwrap(),source.join("runtime/releases/good"));
    assert_eq!(env::args_os().nth(1).unwrap(),"--config");
    assert_eq!(env::args_os().nth(2).unwrap(),source.join("config.toml"));
    let control = PathBuf::from(env::var_os("NIGHTWIRE_CONTROL").unwrap());
    fs::write(control.join("ready"),[]).unwrap();
    while !control.join("accepted").exists() {sleep(Duration::from_millis(50));}
    fs::remove_file(control.join("notice.json")).unwrap();
    fs::write(control.join("request.json"),r#"{"action":"rollback","owner_id":1,"guild_id":2,"channel_id":3}"#).unwrap();
    std::process::exit(75);
}
"""

LEGACY = """
import os, sys, json, time
from pathlib import Path
control = Path(os.environ['NIGHTWIRE_CONTROL'])
source = Path(os.environ['NIGHTWIRE_SOURCE'])
(control / 'ready').touch()
while not (control / 'accepted').exists():
    time.sleep(.05)
notice = control / 'notice.json'
if notice.exists():
    reply = json.loads(notice.read_text())
    notice.unlink()
    if reply['action'] == 'rollback':
        assert reply['outcome'] == 'success'
        assert os.environ['NIGHTWIRE_PREVIOUS'] == 'good'
        (source / 'completed').touch()
        sys.exit(0)
    assert reply['outcome'] == 'rollback'
    assert not (source / 'retry').exists()
    (source / 'retry').touch()
(control / 'request.json').write_text(json.dumps(dict(action='local', owner_id=1, guild_id=2, channel_id=3)))
sys.exit(75)
"""


WORKER = """
import json, os, sys, time
from pathlib import Path

control = Path(os.environ['NIGHTWIRE_CONTROL'])
assert sys.argv[1:] == ['run', '--config', str(control.parent.parent / 'config.toml')]
(control / 'ready').touch()
while not (control / 'accepted').exists():
    time.sleep(.05)
notice = control / 'notice.json'
action = 'local'
if notice.exists():
    response = json.loads(notice.read_text())
    notice.unlink()
    if response['action'] == 'local':
        assert response['outcome'] == 'failed'
        action = 'rollback'
    else:
        assert response['action'] == 'rollback'
        assert response['outcome'] == 'success'
        assert os.environ['NIGHTWIRE_RELEASE'] == 'old'
        assert os.environ['NIGHTWIRE_TRIAL'] == '1'
        (control.parent / 'done').touch()
        sys.exit(0)
request = dict(action=action, owner_id=1, guild_id=2, channel_id=3)
(control / 'request.json').write_text(json.dumps(request))
sys.exit(75)
"""


if __name__ == "__main__":
    unittest.main()
