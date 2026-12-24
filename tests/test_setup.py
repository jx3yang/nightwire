import contextlib
import io
import tempfile
import tomllib
import unittest
from pathlib import Path
from unittest.mock import patch

from nightwire.setup import setup
from nightwire import config, private


class TestSetup(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name).resolve()
        self.config = self.root / "config" / "nightwire.toml"
        self.token = self.config.with_name("token")
        self.ids = ["12345678901234567", "12345678901234568", "12345678901234569"]

    def test_setup_retries_and_permissions(self):
        answers = ["oops", *self.ids]
        output = io.StringIO()
        with (
            patch("builtins.input", side_effect=answers),
            contextlib.redirect_stdout(output),
            patch("getpass.getpass", return_value="secret-token"),
        ):
            setup(self.config)
        data = self.config.read_text()
        self.assertNotIn("secret-token", output.getvalue() + data)
        self.assertEqual(
            tomllib.loads(data),
            {
                "guild_id": int(self.ids[0]),
                "channel_id": int(self.ids[1]),
                "owner_id": int(self.ids[2]),
            },
        )
        self.assertEqual(self.token.read_text().strip(), "secret-token")
        for path in [self.token, self.config]:
            self.assertTrue(private.is_private(path))
        with patch.dict("os.environ", DISCORD_TOKEN=""):
            self.assertEqual(config.token(self.config), "secret-token")

    @patch("builtins.print")
    def test_existing_files(self, _):
        self.token.parent.mkdir()
        self.token.write_text("existing")
        with (
            patch("builtins.input", side_effect=self.ids),
            patch("getpass.getpass") as prompt,
        ):
            setup(self.config)
            prompt.assert_not_called()
        self.assertEqual(self.token.read_text(), "existing")
        with self.assertRaises(FileExistsError):
            setup(self.config)

    @patch("builtins.print")
    def test_skip_token(self, _):
        with (
            patch("builtins.input", side_effect=self.ids),
            patch("getpass.getpass", return_value=""),
        ):
            setup(self.config)
        self.assertFalse(self.token.exists())
