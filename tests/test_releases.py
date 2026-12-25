import json
import os
import subprocess
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

import releases


class BuildTests(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.source = Path(temp.name).resolve() / "source"
        self.output = self.source.parent / "versions"
        self.source.mkdir()
        self.git("init", "-q", "-b", "main")
        for folder in ("nightwire", "tests"):
            (self.source / folder).mkdir()
            (self.source / folder / "__init__.py").touch()
        for name in ("supervisor.py", "releases.py"):
            (self.source / name).touch()
        (self.source / "nightwire/__main__.py").write_text("import discord\n")
        (self.source / "pyproject.toml").write_text(
            '[project]\nname = "nightwire"\ndependencies = ["discord.py>=2.6,<3"]\n'
        )
        (self.source / "tests/test_app.py").write_text("""
import os
import unittest
from pathlib import Path

class TestEnv(unittest.TestCase):
    def test_isolated(self):
        import discord
        import nightwire
        self.assertTrue(Path(discord.__file__).is_relative_to(Path.cwd()))
        self.assertTrue(Path(nightwire.__file__).is_relative_to(Path.cwd()))
        self.assertNotIn("DISCORD_TOKEN", os.environ)
        self.assertFalse((Path.home() / "test-secret").exists())
        self.assertFalse(Path("token").exists())
""")
        self.git("add", ".")
        self.git(
            "-c",
            "user.name=test",
            "-c",
            "user.email=test@example.invalid",
            "commit",
            "-qm",
            "initial",
        )
        self.commit = self.git("rev-parse", "HEAD").strip()

    def git(self, *args):
        return subprocess.check_output(["git", "-C", str(self.source), *args], text=True)

    @unittest.skipIf(os.getenv("NIGHTWIRE_BUILD_TEST"), "A release must not build a nested release")
    def test_local_includes_pending_sources_and_checks_isolation(self):
        (self.source / "nightwire/fresh.py").write_text("version=2")
        (self.source / "nightwire/.env").write_text("secret")
        (self.source / "token").write_text("secret")
        (self.source / "test-secret").touch()
        with patch.dict(os.environ, DISCORD_TOKEN="secret", HOME=str(self.source)):
            release = releases.build(self.source, self.output)
        self.assertEqual(json.loads((release / "release.json").read_text())["commit"], self.commit)
        self.assertFalse((release / "nightwire/.env").exists())
        self.assertFalse((release / "token").exists())
        (self.source / "nightwire/fresh.py").write_text("version=3")
        self.assertEqual((release / "nightwire/fresh.py").read_text(), "version=2")
        subprocess.run(
            [releases.interpreter(release), "-m", "nightwire", "--help"], cwd=release, check=True
        )

    @unittest.skipIf(os.getenv("NIGHTWIRE_BUILD_TEST"), "A release must not build a nested release")
    def test_test_failure_keeps_previous_release(self):
        self.output.mkdir()
        old = self.output / "old"
        old.mkdir()
        (self.source / "tests/test_app.py").write_text("raise Exception('sensitive details')")
        with self.assertRaisesRegex(releases.BuildError, "Release tests failed") as failure:
            releases.build(self.source, self.output)
        self.assertIn("tests.test_app", str(failure.exception))
        self.assertNotIn("sensitive details", str(failure.exception))
        self.assertEqual(list(self.output.iterdir()), [old])

    def test_remote_snapshot_reads_only_git_tree(self):
        self.output.mkdir()
        (self.source / "nightwire/__main__.py").write_text("uncommitted")
        with patch.object(releases, "_fetch", return_value=self.commit):
            releases._snapshot(self.source, self.output, "remote")
        self.assertEqual((self.output / "nightwire/__main__.py").read_text(), "import discord\n")
        self.assertEqual((self.source / "nightwire/__main__.py").read_text(), "uncommitted")

    def test_remote_rejects_unexpected_origin_and_dirty_checkout_before_network(self):
        self.git("remote", "add", "origin", "https://example.invalid/nightwire.git")
        with self.assertRaisesRegex(releases.BuildError, "official"):
            releases._fetch(self.source)
        self.git("remote", "set-url", "origin", "https://github.com/jx3yang/nightwire.git")
        (self.source / "nightwire/new.py").touch()
        with self.assertRaisesRegex(releases.BuildError, "Commit"):
            releases._fetch(self.source)

    def test_symlink_rejected(self):
        self.output.mkdir()
        if os.name == "nt":
            # A junction needs no elevated symlink privilege.
            (self.source / "package").mkdir()
            (self.source / "package/link.py").touch()
            subprocess.run(["cmd", "/c", "mklink", "/J", self.source / "nightwire/link",
                            self.source / "package"], check=True, stdout=subprocess.DEVNULL)
        else:
            (self.source / "nightwire/link.py").symlink_to(self.source / "supervisor.py")
        with self.assertRaisesRegex(releases.BuildError, "Symlinks"):
            releases._snapshot(self.source, self.output, "local")

    def test_remote_fetch_requires_fast_forward_without_checkout_change(self):
        import re

        upstream = self.source.parent / "upstream"
        self.git("clone", "-q", str(self.source), str(upstream))
        self.git("remote", "add", "origin", str(upstream))
        self.git(
            "-C",
            str(upstream),
            "-c",
            "user.name=test",
            "-c",
            "user.email=test@example.invalid",
            "commit",
            "--allow-empty",
            "-qm",
            "new",
        )
        newest = self.git("-C", str(upstream), "rev-parse", "HEAD").strip()
        with patch.object(releases, "ORIGIN", re.compile(re.escape(str(upstream)))):
            self.assertEqual(releases._fetch(self.source), newest)
            self.assertEqual(self.git("rev-parse", "HEAD").strip(), self.commit)
            self.git("-C", str(upstream), "update-ref", "refs/heads/main", self.commit)
            with self.assertRaisesRegex(releases.BuildError, "previously fetched"):
                releases._fetch(self.source)
            self.assertEqual(self.git("rev-parse", "origin/main").strip(), newest)

    def test_reject_post_test_source_changes(self):
        self.output.mkdir()
        manifest = releases._snapshot(self.source, self.output, "local")
        (self.output / "nightwire/__main__.py").write_text("different")
        with self.assertRaisesRegex(releases.BuildError, "changed"):
            releases._seal(self.output, manifest)
