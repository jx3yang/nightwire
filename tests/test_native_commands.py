"""Compatibility checks for the Discord surface and disposable helpers."""
import ast
from pathlib import Path
import unittest

from nightwire import native_admin


class CommandParity(unittest.IsolatedAsyncioTestCase):
    async def test_help_and_search(self):
        topics = await native_admin.run(dict(command="topics", options={"topic": "status"}))
        self.assertIn("value", topics)
        help_text = await native_admin.run(dict(command="help", options={}))
        self.assertIn("/status", help_text)

    def test_registered_commands_have_a_worker_route(self):
        root = Path(__file__).resolve().parents[1]
        src = root / "native/worker/src"
        if not src.is_dir():
            self.skipTest("Frozen Python release excludes Rust sources")
        tree = ast.parse((root / "nightwire/discord_bot.py").read_bytes())
        registered = set()
        for node in ast.walk(tree):
            if not isinstance(node, ast.AsyncFunctionDef):
                continue
            for dec in node.decorator_list:
                if isinstance(dec, ast.Call) and ast.unparse(dec.func) == "tree.command":
                    names = [arg.value.value for arg in dec.keywords if arg.arg == "name"]
                    registered.add(names[0] if names else node.name)
        self.assertGreaterEqual(len(registered), 33)
        code = (src / "main.rs").read_text(encoding="utf8")
        dispatch = code[code.index("async fn command("):code.index("async fn launch(")]
        maintenance = (src / "maintenance.rs").read_text(encoding="utf8")
        self.assertEqual({name for name in registered
                          if f'"{name}"' not in dispatch + maintenance}, set())
