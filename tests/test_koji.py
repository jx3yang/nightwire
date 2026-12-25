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
        self.state_folder = Path(self.enterContext(TemporaryDirectory())).resolve()
        self.home = Path(self.enterContext(TemporaryDirectory())).resolve()
        self.enterContext(
            patch.dict(os.environ, HOME=str(self.home), XDG_STATE_HOME="", NIGHTWIRE_CONTROL="")
        )
        self.enterContext(patch("nightwire.paths.projects", return_value=self.home / "Projects"))
        if os.name == "nt":
            self.enterContext(patch.dict(os.environ, USERPROFILE=str(self.home)))
            self.enterContext(patch("nightwire.runners.executable", return_value="codex.exe"))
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
        if os.name == "nt":
            import win32crypt
            path.write_bytes(win32crypt.CryptProtectData(
                path.read_bytes(), None, None, None, None, 1
            ))
        else:
            path.chmod(0o600)
        return path

    async def test_session_browser_handback_usage(self):
        path = self.checkpoint()
        saved = await history.locate(SID)
        self.assertEqual((saved.cwd, saved.agent), (self.cwd, "koji"))
        self.assertEqual((await history.browse("koji"))[0][0].id, SID)
        self.assertEqual(await history.resolve("koji", self.cwd, SID), SID)
        command = "koji-code.cmd" if os.name == "nt" else "koji-code"
        self.assertIn(command + " resume " + SID, history.handback("koji", SID))
        self.assertIn("11 input · 7 output", usage.context_line("koji", SID, self.cwd))
        with self.assertRaises(ValueError):
            await history.locate(SID, "codex")
        if os.name == "nt":
            path.write_bytes(b"not encrypted")
        else:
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
            "cli": "MODES={'agent':'agent','zerg':'zerg','cook':'cook'}",
            "shell": """import shlex
def bash_path(): return 'C:/Program Files/Git/usr/bin/bash.exe'
class Shell:
    def __init__(self,cwd,scratch): self.scratch=scratch
    def run(self,command):
        if command == "echo native": return {"output": "native"}
        args=shlex.split(command)
        if args[1]=='env':
            assert args[2:5]==['MSYS2_ARG_CONV_EXCL=*','codex.exe','sandbox']
            assert args[-5].endswith('/bash.exe')
            return {'output':' '.join(args)}
        assert args[:4]==['exec','codex','sandbox','-c']
        assert args[7:-1]==['--','/bin/bash','--noprofile','--norc','-c']
        return {'output':args[4]+' '+args[6]+' '+args[-1]}
""",
            "session": f"""class Session:
    @staticmethod
    def folder(cwd): return cwd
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
        self.shell=shell
    def ask(self,prompt,modes,explicit,**options):
        assert 'private input' not in str(sys.argv)
        assert 'OPENAI_API_KEY' not in os.environ
        assert self.api.create('', [], ['bash'])
        if isinstance(prompt, list):
            assert prompt[1]["image_url"].startswith("data:image/png;base64,")
            return "image received"
        if prompt.startswith("powershell.exe") or prompt.startswith("echo"):
            assert self.approve(prompt)
            return type(self.shell)(None,self.shell.scratch).run(prompt)["output"]
        self.emit('checking')
        first=self.approve('one',mode='agent')
        second=self.approve('two')
        return f'{first} {second} {explicit} {self.api.model} {options["effort"]}'
""",
        }
        for name, text in files.items():
            (package / (name + ".py")).write_text(text)

    async def turn(self, session=None, writable=True, prompt="!cook private input", **options):
        with patch.dict(os.environ, OPENAI_API_KEY="unrelated"):
            return await koji_runner.run(
                "koji",
                self.cwd,
                prompt,
                session,
                self.emit,
                writable=writable,
                ask=self.ask,
                model="test-model",
                effort="high",
                **options,
            )

    async def test_native_worker_shell(self):
        self.fake()
        result = await self.turn(
            prompt="echo native",
            confirm_writes=False,
            full_host=True,
            windows_access=True,
            network=True,
        )
        self.assertEqual(result, (SID, "native"))
        self.ask.assert_not_awaited()

    async def test_approval_turn_and_saved_ask(self):
        self.fake()
        self.assertEqual(await self.turn(), (SID, "True True cook test-model high"))
        self.ask.assert_awaited_once()
        self.assertEqual(self.ask.await_args.args[1], ["Deny", "Allow once"])
        self.ask.reset_mock()
        self.ask.side_effect = ["Deny", "Allow once"]
        (self.cwd / (SID + ".json")).touch()
        self.assertEqual(
            await self.turn(SID, confirm_writes=False), (SID, "False True cook test-model high")
        )
        self.assertEqual(self.ask.await_count, 2)
        self.assertNotIn("Allow turn", self.ask.await_args.args[1])

    async def test_decline_before_api(self):
        self.fake()
        self.ask.return_value = "Deny"
        with self.assertRaisesRegex(RunnerError, "declined"):
            await self.turn(network=True, windows_access=True)
        if os.name != "nt":
            self.assertIn("PowerShell", self.ask.await_args.args[0])

    async def test_delegation_alias_and_images(self):
        self.fake()
        for command in ("!zerg", "!swarm"):
            _, answer = await self.turn(prompt=command + " work", confirm_writes=False)
            self.assertIn("zerg", answer)
        image = self.cwd / "image.png"
        image.write_bytes(b"image")
        _, answer = await self.turn(image_path=image)
        self.assertEqual(answer, "image received")

    @unittest.skipUnless(os.name == "nt", "Windows sandbox")
    async def test_windows_worker_and_missing_checkpoint(self):
        self.fake()
        _, result = await self.turn(prompt="echo restricted", writable=False)
        self.assertIn('sandbox_mode="read-only"', result)
        self.assertIn("network_access=false", result)
        with self.assertRaisesRegex(RunnerError, "checkpoint missing"):
            await self.turn(SID, writable=False)

    @unittest.skipIf(os.name == "nt", "Linux sandbox")
    async def test_worker_sandbox_and_windows(self):
        self.fake()
        command = "echo 'one'; echo $(date)"
        _, result = await self.turn(prompt=command, network=True, confirm_writes=False)
        self.assertIn('sandbox_mode="workspace-write"', result)
        self.assertIn("network_access=true", result)
        self.assertTrue(result.endswith(command))
        ps = "powershell.exe -Command Get-Date"
        with patch("nightwire.windows.execute", return_value=(0, "today")) as execute:
            _, result = await self.turn(
                writable=False, prompt=ps, network=True, windows_access=True
            )
            self.assertIn('sandbox_mode="read-only"', result)
            self.assertIn("network_access=false", result)
            execute.assert_not_awaited()
            self.assertEqual(
                await self.turn(prompt=ps, windows_access=True, confirm_writes=False),
                (SID, "today"),
            )
            execute.assert_awaited_once_with("Get-Date")
        self.ask.assert_not_awaited()

    async def test_thread_followup(self):
        m = Manager(Config(1, 2, 3, codex_steering=False), self.state_folder / "state.sqlite")
        self.addAsyncCleanup(m.close)
        send = AsyncMock()
        with patch("nightwire.manager.koji_runner.run", return_value=(SID, "done")) as run:
            await m.start(1, "koji", self.cwd, "first", send, mode="read")
            await m.reply(1, "second", send)
            await m.tasks[1]
            self.assertEqual([call.args[3] for call in run.await_args_list], [None, SID])
            self.assertFalse(run.await_args.kwargs["writable"])
            self.assertEqual(m._thread(1)["session"], SID)
