import os
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

from nightwire.config import load
from nightwire.manager import Manager, UserError


class DefaultProjectsTests(unittest.TestCase):
    def test_platform_default(self):
        from nightwire import paths
        from nightwire.help import guide

        expected = Path(r"C:\Projects") if os.name == "nt" else Path.home().resolve() / "Projects"
        self.assertEqual(paths.projects(), expected)
        self.assertIn(str(expected) if os.name == "nt" else "~/Projects", guide("ask"))


class DirectoryTests(unittest.IsolatedAsyncioTestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        home = Path(tmp.name).resolve()
        self.enterContext(patch("nightwire.paths.projects", return_value=home / "Projects"))
        mock = patch.object(Path, "home", return_value=home)
        mock.start()
        self.addCleanup(mock.stop)
        self.path = home / "config.toml"
        self.ids = (
            "guild_id=12345678901234567\nchannel_id=12345678901234568\nowner_id=12345678901234569\n"
        )

    async def test_old_aliases_are_ignored_and_no_registry_created(self):
        self.path.write_text(
            self.ids + 'discover=false\nwritable=["old"]\n[projects]\nold="/missing/folder"\n'
        )
        cfg = load(self.path)
        self.assertFalse(hasattr(cfg, "projects"))
        self.assertFalse(self.path.with_suffix(".aliases.sqlite").exists())

    async def test_missing_projects_created_and_symlinks_rejected(self):
        home = self.path.parent
        state = home / "state"
        state.mkdir()
        self.path.write_text(self.ids)
        m = Manager(load(self.path), state / "db")
        self.addAsyncCleanup(m.close)
        self.assertEqual(m.default_directory(), home / "Projects")
        (home / "Projects").rmdir()
        if os.name == "nt":
            import _winapi
            _winapi.CreateJunction(str(state), str(home / "Projects"))
        else:
            (home / "Projects").symlink_to(state)
        with self.assertRaises(UserError):
            m.default_directory()

    async def test_upgrade_uses_stored_folder_and_retains_explicit_access(self):
        self.path.write_text(self.ids)
        cfg = load(self.path)
        state = self.path.parent / "private"
        state.mkdir()
        db = state / "db"
        m = Manager(cfg, db)
        folder = m.default_directory()
        for tid, mode in enumerate(("read", "ask", "write"), 1):
            m.bind(tid, "codex", folder, mode=mode)
        m.db.execute("UPDATE threads SET project='old-alias'")
        m.codex_network(False)
        await m.close()
        self.path.write_text(self.ids + '[projects]\nold-alias="/deleted"\n')
        m = Manager(load(self.path), db)
        self.addAsyncCleanup(m.close)
        self.assertFalse(m.codex_network())
        for tid, mode in enumerate(("read", "ask", "write"), 1):
            self.assertEqual(m.permission_mode(m._thread(tid)), mode)
            self.assertEqual(m._thread(tid)["cwd"], str(folder))

    async def test_host_defaults_across_agents_and_operating_systems(self):
        self.path.write_text(self.ids)
        state = self.path.parent / "state"
        state.mkdir()
        m = Manager(load(self.path), state / "db")
        self.addAsyncCleanup(m.close)
        for tid, agent in enumerate(("codex", "claude", "koji"), 1):
            m.bind(tid, agent, m.default_directory())
            for wsl in (True, False):
                with patch("nightwire.windows.NATIVE", False), patch("nightwire.windows.is_wsl", return_value=wsl):
                    self.assertEqual(m.codex_windows(tid), wsl)
                    self.assertIn("FULL HOST", m.status(tid))
                    self.assertEqual(m.permission_mode(m._thread(tid)), "write")
            m.set_full_host(tid, False)
            self.assertNotIn("FULL HOST", m.status(tid))
