"""Exercise the Python-release bridge without touching Discord or a real configuration."""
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
