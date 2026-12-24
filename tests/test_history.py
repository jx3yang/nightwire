import json
import os
import re
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch
from uuid import uuid4

from nightwire.history import discover, generated_image, handback, resolve


class HistoryTests(unittest.IsolatedAsyncioTestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.home = Path(tmp.name).resolve()
        patch_home = patch.dict(os.environ, HOME=str(self.home), USERPROFILE=str(self.home))
        patch_home.start()
        self.addCleanup(patch_home.stop)
        self.cwd = self.home / "private app"
        self.cwd.mkdir()
        self.claude = self.home / ".claude/projects" / re.sub("[^a-zA-Z0-9]", "-", str(self.cwd))
        self.codex = self.home / ".codex/sessions/2026/01/01"
        self.codex.mkdir(parents=True)
        self.claude.mkdir(parents=True)

    def rollout(self, **kw):
        sid = str(uuid4())
        path = self.codex / f"rollout-2026-01-01T00-00-00-{sid}.jsonl"
        meta = dict(cwd=str(self.cwd), id=sid, source="cli", title="private content")
        meta.update(kw)
        path.write_text(json.dumps(dict(type="session_meta", payload=meta)) + "\n")
        return sid, path

    async def test_codex(self):
        older, path = self.rollout()
        os.utime(path, (123, 123))
        latest, recent = self.rollout()
        self.rollout(cwd=str(self.cwd / "subdir"))
        self.rollout(id=str(uuid4()))
        self.rollout(source={"subagent": {}})
        listing = await discover("codex", self.cwd)
        self.assertEqual([row.id for row in listing], [latest, older])
        self.assertNotIn("private", listing[0].label)
        self.assertEqual(len(await discover("codex", self.cwd, 1)), 1)
        self.assertEqual(await resolve("codex", self.cwd, older), older)
        recent.unlink()
        with self.assertRaisesRegex(ValueError, "No matching"):
            await resolve("codex", self.cwd, latest)

    @unittest.skipUnless(os.name == "nt", "Windows paths")
    async def test_native_paths(self):
        from nightwire.paths import workspace

        self.assertTrue(workspace(Path(r"\\server\files\project")))
        self.assertFalse(workspace(Path(r"\\wsl.localhost\Ubuntu\home")))
        self.assertFalse(workspace(Path(r"\\wsl$\Ubuntu\home")))
        sid, _ = self.rollout(cwd="\\\\?\\" + str(self.cwd).upper())
        self.assertEqual(await resolve("codex", self.cwd, sid), sid)

    async def test_claude(self):
        sid = str(uuid4())
        path = self.claude / f"{sid}.jsonl"
        row = dict(cwd=str(self.cwd), sessionId=sid, message="private content")
        path.write_text("{}\n" + json.dumps(row) + "\n")
        self.assertEqual(await resolve("claude", self.cwd, sid), sid)
        row["isSidechain"] = True
        path.write_text(json.dumps(row) + "\n")
        self.assertFalse(await discover("claude", self.cwd))
        row.update(isSidechain=False, cwd=str(self.home / "private-app"))
        path.write_text(json.dumps(row) + "\n")
        self.assertFalse(await discover("claude", self.cwd))

    async def test_ignore_malformed_and_redirects(self):
        _, path = self.rollout()
        if os.name == "nt":
            import _winapi
            target = self.codex.rename(self.home / "away")
            _winapi.CreateJunction(str(target), str(self.codex))
        else:
            real = path.rename(self.home / "away")
            path.symlink_to(real)
        _, bad = self.rollout()
        bad.write_bytes(b"[broken\n")
        self.assertFalse(await discover("codex", self.cwd))

    async def test_invalid_id_and_commands(self):
        sid, _ = self.rollout()
        self.assertEqual(handback("codex", sid), f"codex resume {sid}")
        self.assertEqual(handback("claude", sid), f"claude --resume {sid}")
        for agent, value in [("bad", sid), ("codex", sid + ";echo"), ("claude", "../")]:
            with self.assertRaises(ValueError):
                handback(agent, value)
            with self.assertRaises(ValueError):
                await resolve(agent, self.cwd, value)

    async def test_direct_lookup_outside_picker_and_filters(self):
        from nightwire.history import locate, recent

        sid, path = self.rollout()
        os.utime(path, (1, 1))
        for _ in range(26):
            self.rollout()
        self.assertNotIn(sid, [item.id for item in await discover("codex", self.cwd)])
        saved = await locate(f" `{sid.upper()}` ")
        self.assertEqual((saved.agent, saved.cwd, saved.id), ("codex", self.cwd, sid))
        self.assertEqual((await recent("codex", {self.cwd}, sid))[0].id, sid)
        for invalid in (sid[:8], "../" + sid, self.rollout(source={"subagent": {}})[0]):
            with self.assertRaises(ValueError):
                await locate(invalid)

    async def test_ambiguous_id(self):
        from nightwire.history import locate

        sid, _ = self.rollout()
        (self.claude / f"{sid}.jsonl").write_text(
            json.dumps({"sessionId": sid, "cwd": str(self.cwd)})
        )
        with self.assertRaisesRegex(ValueError, "Ambiguous"):
            await locate(sid)
        self.assertEqual((await locate(sid, "claude")).agent, "claude")

    def test_generated_images_only_from_the_current_session(self):
        sid = str(uuid4())
        folder = self.home / ".codex/generated_images" / sid
        item = dict(
            type="image_generation", status="completed", saved_path=str(folder / "plot.png")
        )
        self.assertEqual(generated_image(sid, item), folder / "plot.png")
        self.assertIsNone(generated_image(str(uuid4()), item))
        self.assertIsNone(generated_image(sid, dict(item, status="failed")))
        self.assertIsNone(generated_image(sid, dict(item, type="fileChange")))
        for path in (folder / "../private.png", folder / "auth.json", self.home / "unrelated.png"):
            self.assertIsNone(generated_image(sid, dict(item, saved_path=str(path))))
