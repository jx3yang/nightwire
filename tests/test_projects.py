import tempfile
import unittest
from pathlib import Path
from unittest.mock import Mock, patch

from nightwire.config import load
from nightwire.discord_bot import create_client
from nightwire.manager import Manager


class DiscoveryTests(unittest.IsolatedAsyncioTestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        home = Path(tmp.name).resolve()
        mock = patch.object(Path, "home", return_value=home)
        mock.start()
        self.addCleanup(mock.stop)
        self.root = home / "Projects"
        self.root.mkdir()
        self.path = home / "config.toml"
        self.ids = (
            "guild_id=12345678901234567\nchannel_id=12345678901234568\nowner_id=12345678901234569\n"
        )
        self.path.write_text(self.ids)

    def repo(self, name):
        folder = self.root / name
        (folder / ".git").mkdir(parents=True)
        return folder

    async def test_direct_checkouts(self):
        folder = self.repo("LAM")
        self.repo("outer/nested")
        self.repo(".hidden")
        (self.root / "linked").symlink_to(folder)
        work = self.root / "My Worktree"
        work.mkdir()
        (work / ".git").write_text("gitdir: ../repo/.git/worktrees/example")
        config = load(self.path)
        self.assertEqual(config.projects, {"lam": folder, "my-worktree": work})
        self.assertFalse(config.writable)

    async def test_persistent_reservations(self):
        original = self.repo("foo bar")
        self.path.write_text(self.ids + 'writable=["foo-bar"]\n')
        config = load(self.path)
        other = self.repo("Foo Bar")
        await config.discovery.refresh(config.projects)
        self.assertEqual(config.projects["foo-bar-2"], other)
        self.assertEqual(load(self.path).projects["foo-bar"], original)
        original.rename(self.root / ".removed")
        await config.discovery.refresh(config.projects)
        self.assertNotIn("foo-bar", config.projects)
        self.assertNotIn("foo-bar-2", config.writable)
        with self.assertRaisesRegex(ValueError, "writable"):
            load(self.path)

    async def test_manual(self):
        app = self.repo("app")
        self.repo("other")
        manual = f'[projects]\ncustom="{app}"\n'
        self.path.write_text(self.ids + manual)
        self.assertEqual(set(load(self.path).projects), {"custom", "other"})
        self.path.write_text(self.ids + "discover=false\n" + manual)
        self.assertEqual(load(self.path).projects, {"custom": app})

    async def test_refresh_preserves_legacy_mappings_without_a_picker(self):
        config = load(self.path)
        self.assertEqual(config.projects, {})
        client = create_client(config, Mock(spec=Manager))
        command = client.tree.get_command("ask", guild=client.guild_scope)
        self.assertNotIn("project", command._params)
        folder = self.repo("Demo App")
        await client.refresh_projects()
        self.assertEqual(config.projects["demo-app"], folder)
