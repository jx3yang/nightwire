import hashlib
import json
import os
import unittest
from pathlib import Path
from tempfile import TemporaryDirectory
from unittest.mock import AsyncMock, patch

from nightwire import history, koji_runner, usage
from nightwire.config import Config
from nightwire.manager import Manager
from nightwire.runners import RunnerError

SID = "ac" * 16


class KojiTests(unittest.IsolatedAsyncioTestCase):
    def setUp(self):
        self.home = Path(self.enterContext(TemporaryDirectory())).resolve()
        self.enterContext(
            patch.dict(os.environ, HOME=str(self.home), XDG_STATE_HOME="", NIGHTWIRE_CONTROL="")
        )
        self.cwd = self.home / "workspace"
        self.cwd.mkdir()
        self.emit = AsyncMock()
        self.ask = AsyncMock(return_value="Allow once")

    def checkpoint(self):
        folder = (
            self.home / ".local/state/koji-code" / hashlib.sha256(os.fsencode(self.cwd)).hexdigest()
        )
        folder.mkdir(parents=True, mode=0o700)
        path = folder / f"{SID}.json"
        path.write_text(
            json.dumps(
                dict(
                    version=1,
                    ask=True,
                    cwd=str(self.cwd),
                    status="complete",
                    history=["private"],
                    usage=dict(input_tokens=11, output_tokens=7),
                )
            )
        )
        path.chmod(0o600)
        return path

    async def test_session_browser_handback_usage(self):
        path = self.checkpoint()
        saved = await history.locate(SID)
        self.assertEqual((saved.cwd, saved.agent), (self.cwd, "koji"))
        self.assertEqual((await history.browse("koji"))[0][0].id, SID)
        self.assertEqual(await history.resolve("koji", self.cwd, SID), SID)
        self.assertIn("koji-code resume " + SID, history.handback("koji", SID))
        self.assertIn("11 input · 7 output", usage.context_line("koji", SID, self.cwd))
        with self.assertRaises(ValueError):
            await history.locate(SID, "codex")
        path.chmod(0o644)
        self.assertEqual(await history.browse("koji"), [])

    async def test_missing_install(self):
        with self.assertRaisesRegex(RunnerError, "checkout"):
            await koji_runner.run(
                "koji", self.cwd, "hi", None, self.emit, writable=False, ask=self.ask
            )

    def fake(self):
        package = self.home / "Projects/koji-code/koji"
        package.mkdir(parents=True)
        files = {
            "__init__": "",
            "credentials": "def load_key(): return 'offline'",
            "api": """class ApiError(Exception): pass
class Responses:
    def __init__(self,key): self.model='test'
    def create(self,instructions,items,tools,**kwargs): return tools
""",
            "cli": "MODES={'agent':'agent','swarm':'swarm','cook':'cook'}",
            "shell": "def Shell(*args): return None",
            "session": f"""class Session:
    def __init__(self,cwd,key,session_id): self.id=session_id or '{SID}'
    def restore(self,agent):
        self.ask=True
        return 'complete'
""",
            "agent": """import os, sys
class Agent:
    def __init__(self,api,shell,approve,emit):
        self.api,self.approve,self.emit=api,approve,emit
        self.workflow=None
    def ask(self,prompt,modes,explicit,**options):
        assert 'private input' not in str(sys.argv)
        assert 'OPENAI_API_KEY' not in os.environ
        if not modes:
            assert not self.api.create('', [], ['bash'])
            assert not self.approve('blocked')
            return 'chat'
        self.emit('checking')
        first=self.approve('one',mode='agent')
        second=self.approve('two')
        return f'{first} {second} {explicit} {self.api.model} {options["effort"]}'
""",
        }
        for name, text in files.items():
            (package / (name + ".py")).write_text(text)

    async def turn(self, session=None, writable=True):
        with patch.dict(os.environ, OPENAI_API_KEY="unrelated"):
            return await koji_runner.run(
                "koji",
                self.cwd,
                "!cook private input",
                session,
                self.emit,
                writable=writable,
                ask=self.ask,
                model="test-model",
                effort="high",
            )

    async def test_approval_turn_and_saved_ask(self):
        self.fake()
        self.ask.return_value = "Allow turn"
        self.assertEqual(await self.turn(), (SID, "True True cook test-model high"))
        self.ask.assert_awaited_once()
        self.assertIn("Allow turn", self.ask.await_args.args[1])
        self.ask.reset_mock()
        self.ask.side_effect = ["Deny", "Allow once"]
        self.assertEqual(await self.turn(SID), (SID, "False True cook test-model high"))
        self.assertEqual(self.ask.await_count, 2)
        self.assertNotIn("Allow turn", self.ask.await_args.args[1])

    async def test_tool_free_chat(self):
        self.fake()
        self.assertEqual(await self.turn(writable=False), (SID, "chat"))
        self.ask.assert_not_awaited()

    async def test_thread_followup(self):
        m = Manager(Config(1, 2, 3, {"app": self.cwd}), self.home / "state.sqlite")
        self.addAsyncCleanup(m.close)
        send = AsyncMock()
        with patch("nightwire.manager.koji_runner.run", return_value=(SID, "done")) as run:
            await m.start(1, "koji", "app", "first", send)
            await m.reply(1, "second", send)
            await m.tasks[1]
            self.assertEqual([call.args[3] for call in run.await_args_list], [None, SID])
            self.assertFalse(run.await_args.kwargs["writable"])
            self.assertEqual(m._thread(1)["session"], SID)
