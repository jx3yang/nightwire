import asyncio
import json
import os
import sys
import tempfile
import unittest
from pathlib import Path
from unittest.mock import AsyncMock, patch

from nightwire.runners import RunnerError, run
from tests.cli import fake_cli

SID = "0199a213-81c0-7800-8aa1-bbab2a035a53"
PROMPT = "--flag\n$(ls) 🪴"


class RunnerTests(unittest.IsolatedAsyncioTestCase):
    def setUp(self):
        fake_cli(self)
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.cwd = Path(tmp.name)
        env = patch.dict(os.environ, PATH=str(self.cwd), USERPROFILE=str(self.cwd), DISCORD_TOKEN="private")
        env.start()
        self.addCleanup(env.stop)
        self.emit = AsyncMock()

    def fake(self, agent, events, ending=""):
        path = self.cwd / agent
        stream = "\n".join(json.dumps(e) for e in events)
        path.write_text(f"""#!{sys.executable}
import sys, json, os
assert 'DISCORD_TOKEN' not in os.environ
assert sys.stdin.buffer.read() == {PROMPT.encode()!r}
with open('args', 'w') as f:
    json.dump(sys.argv[1:], f)
print({stream!r}, flush=True)
{ending}
""")
        path.chmod(0o700)

    def args(self):
        args = json.loads((self.cwd / "args").read_text())
        self.assertNotIn(PROMPT, args)
        return args

    @patch("nightwire.gpu.supported", return_value=True)
    @patch("nightwire.gpu._launcher")
    async def test_codex(self, launcher, _supported):
        launcher.get.return_value = "/test/nightwire-gpu"
        self.fake(
            "codex",
            [
                {"type": "thread.started", "thread_id": SID},
                {
                    "type": "item.started",
                    "item": {"type": "command_execution", "command": "private"},
                },
                {"type": "item.completed", "item": {"type": "agent_message", "text": "Answer"}},
                {"type": "turn.completed"},
            ],
        )
        result = await run("codex", self.cwd, PROMPT, None, self.emit)
        self.assertEqual(result, (SID, "Answer"))
        self.emit.assert_awaited_once_with("Running a command…")
        self.assertNotIn("nightwire_gpu", str(self.args()))
        self.assertIn("read-only", self.args())
        if os.name == "nt":
            self.assertIn('windows.sandbox="unelevated"', self.args())
            (self.cwd / ".codex").mkdir()
            (self.cwd / ".codex/config.toml").write_text('[windows]\nsandbox="elevated"')
        await run("codex", self.cwd, PROMPT, SID, self.emit, writable=True)
        self.assertIn("workspace-write", self.args())
        if os.name == "nt":
            self.assertIn('windows.sandbox="elevated"', self.args())
        self.assertEqual(self.args()[-3:], ["resume", SID, "-"])
        self.assertIn("sandbox_workspace_write.network_access=false", self.args())
        await run("codex", self.cwd, PROMPT, SID, self.emit, writable=True, network=True)
        self.assertIn("sandbox_workspace_write.network_access=true", self.args())
        self.assertEqual(self.args()[-3:], ["resume", SID, "-"])
        self.assertNotIn("nightwire_windows", str(self.args()))
        await run("codex", self.cwd, PROMPT, SID, self.emit, writable=True, windows_access=True)
        self.assertEqual("mcp_servers.nightwire_windows" in str(self.args()), os.name != "nt")
        self.assertEqual(self.args()[-3:], ["resume", SID, "-"])
        await run("codex", self.cwd, PROMPT, None, self.emit, network=True, windows_access=True)
        self.assertNotIn("nightwire_windows", str(self.args()))
        self.assertNotIn("sandbox_workspace_write.network_access=true", self.args())

        for session in (None, SID):
            await run(
                "codex",
                self.cwd,
                PROMPT,
                session,
                self.emit,
                writable=True,
                network=True,
                windows_access=True,
                full_host=True,
            )
            self.assertIn("danger-full-access", self.args())
            self.assertNotIn("nightwire_windows", str(self.args()))
        with self.assertRaisesRegex(RunnerError, "Full host requires"):
            await run(
                "codex",
                self.cwd,
                PROMPT,
                None,
                self.emit,
                network=True,
                windows_access=True,
                full_host=True,
            )

    async def test_codex_commentary_is_separate_from_final(self):
        self.fake(
            "codex",
            [
                {"type": "thread.started", "thread_id": SID},
                {
                    "type": "item.completed",
                    "item": {"type": "agent_message", "phase": "commentary", "text": "Update"},
                },
                {"type": "item.completed", "item": {"type": "reasoning", "text": "PRIVATE"}},
                {"type": "item.completed", "item": {"type": "agent_message", "text": "Answer"}},
                {"type": "turn.completed"},
            ],
        )
        self.assertEqual(await run("codex", self.cwd, PROMPT, None, self.emit), (SID, "Answer"))
        self.emit.assert_awaited_once_with("Update")

    async def test_claude(self):
        self.fake(
            "claude",
            [
                {
                    "type": "assistant",
                    "message": {
                        "content": [
                            {"type": "thinking", "thinking": "private"},
                            {"type": "tool_use", "name": "Read"},
                        ]
                    },
                },
                {"type": "result", "subtype": "success", "session_id": SID, "result": "OK"},
            ],
        )
        result = await run("claude", self.cwd, PROMPT, SID, self.emit)
        self.assertEqual(result, (SID, "OK"))
        self.emit.assert_awaited_once_with("Inspecting files…")
        self.assertEqual(self.args()[-2:], ["--resume", SID])
        self.assertIn("Read,Glob,Grep", self.args())
        await run("claude", self.cwd, PROMPT, None, self.emit, writable=True)
        self.assertIn("Read,Glob,Grep,Edit,Write", self.args())
        await run(
            "claude",
            self.cwd,
            PROMPT,
            SID,
            self.emit,
            writable=True,
            network=True,
            windows_access=True,
            full_host=True,
        )
        self.assertNotIn("--restricted", self.args())
        self.assertNotIn("--tools", self.args())
        self.assertIn("bypassPermissions", self.args())

    async def test_safe_failure(self):
        self.fake(
            "claude",
            [{"type": "result", "is_error": True, "result": "private"}],
            "print('private', file=sys.stderr)",
        )
        with self.assertRaises(RunnerError) as error:
            await run("claude", self.cwd, PROMPT, None, self.emit)
        self.assertNotIn("private", str(error.exception))
        self.emit.assert_not_awaited()

    async def test_cancellation(self):
        started = asyncio.Event()
        self.fake(
            "codex",
            [{"type": "item.started", "item": {"type": "command_execution"}}],
            "import time; time.sleep(30)",
        )
        task = asyncio.create_task(
            run("codex", self.cwd, PROMPT, None, AsyncMock(side_effect=lambda _: started.set()))
        )
        await asyncio.wait_for(started.wait(), 3)
        task.cancel()
        with self.assertRaises(asyncio.CancelledError):
            await asyncio.wait_for(task, 3)
