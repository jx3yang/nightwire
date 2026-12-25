import asyncio
import os
import sys
import unittest
from pathlib import Path
from tempfile import TemporaryDirectory
from unittest.mock import AsyncMock, patch

from nightwire import interactive as api
from tests.cli import fake_cli

SID = "0199a213-81c0-7800-8aa1-bbab2a035a53"


class InteractiveTests(unittest.IsolatedAsyncioTestCase):
    def setUp(self):
        fake_cli(self)
        tmp = TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.cwd = Path(tmp.name)
        env = patch.dict(os.environ, PATH=str(self.cwd), USERPROFILE=str(self.cwd), DISCORD_TOKEN="private")
        env.start()
        self.addCleanup(env.stop)
        self.ask = AsyncMock(return_value="Blue")
        self.emit = AsyncMock()

    def executable(self, name, script):
        path = self.cwd / name
        path.write_text(
            f"""#!{sys.executable}
import sys, json, os
assert 'DISCORD_TOKEN' not in os.environ
def send(**msg): print(json.dumps(msg), flush=True)
def read(): return json.loads(input())
sid = '{SID}'
questions = [dict(id='color',question='Color?',options=[dict(label='Blue'),dict(label='Red')])]
"""
            + script
        )
        path.chmod(0o700)

    async def execute(self, name, writable=False):
        # Windows starts the Job Object helper and a fresh Python CLI per test.
        async with asyncio.timeout(15 if os.name == "nt" else 3):
            return await api.run(
                name, self.cwd, "hello", SID, self.emit, ask=self.ask, writable=writable
            )

    async def test_codex_generated_image_without_text(self):
        self.executable(
            "codex",
            """
read()
send(id=1,result={})
read()
read()
send(id=2,result=dict(thread=dict(id=sid),approvalPolicy="never",cwd=os.getcwd(),
                      sandbox=dict(type="readOnly",networkAccess=False)))
read()
send(id=3,result=dict(turn=dict(id="t")))
path = os.path.expanduser("~/.codex/generated_images/"+sid+"/diagram.png")
for turn in ("other", "t"):
    send(method="item/completed",params=dict(threadId=sid,turnId=turn,
        item=dict(type="imageGeneration",status="completed",savedPath=path)))
send(method="turn/completed",params=dict(threadId=sid,turn=dict(id="t",status="completed")))
""",
        )
        self.assertEqual(await self.execute("codex"), (SID, "Generated image."))
        self.emit.assert_awaited_once_with(
            Path.home() / ".codex/generated_images" / SID / "diagram.png"
        )

    async def test_codex(self):
        self.executable(
            "codex",
            """
assert read()['method'] == 'initialize'
send(id=1,result={})
assert read()['method'] == 'initialized'
req = read()
assert req['method'] == 'thread/resume' and req['params']['threadId'] == sid
assert req['params']['sandbox'] == 'read-only'
send(id=2,result=dict(thread=dict(id=sid),approvalPolicy='never',cwd=os.getcwd(),
                      sandbox=dict(type='readOnly',networkAccess=False)))
assert read()['params']['input'][0]['text']=='hello'
send(id=3,result=dict(turn=dict(id='t')))
for turn,retry in [('other',True),('t',False),('t',True)]:
    send(method='error',params=dict(threadId=sid,turnId=turn,willRetry=retry,
                                   error=dict(message='sensitive transport details')))
send(id=4,method='item/commandExecution/requestApproval',params={})
assert read()['result']['decision']=='decline'
send(id=5,method='item/tool/requestUserInput',params=dict(threadId=sid,turnId='t',questions=questions))
assert read()['result']['answers']['color']['answers']==['Blue']
send(method='item/completed',params=dict(threadId=sid,turnId='t',item=dict(type='agentMessage',text='ok')))
send(method='turn/completed',params=dict(threadId=sid,turn=dict(id='t',status='completed')))
""",
        )
        self.assertEqual(await self.execute("codex"), (SID, "ok"))
        self.ask.assert_awaited_once_with("Color?", ["Blue", "Red"])
        self.emit.assert_awaited_once_with("Codex reported a temporary error and is retrying this turn.")

    async def test_large_resume_omits_history_and_continues_original_thread(self):
        self.executable(
            "codex",
            """
read()
send(id=1,result={})
read()
req=read()
assert req["method"]=="thread/resume" and req["params"]["threadId"]==sid
turns=[] if req["params"].get("excludeTurns") else [{"text":"x"*(9*1024*1024)}]
send(id=2,result=dict(thread=dict(id=sid,turns=turns),approvalPolicy="never",
                      cwd=os.getcwd(),sandbox=dict(type="readOnly",networkAccess=False)))
turn=read()
assert turn["method"]=="turn/start" and turn["params"]["threadId"]==sid
assert turn["params"]["input"][0]["text"]=="hello"
send(id=3,result=dict(turn=dict(id="t")))
send(method="item/completed",params=dict(threadId=sid,turnId="t",item=dict(type="agentMessage",text="continued")))
send(method="turn/completed",params=dict(threadId=sid,turn=dict(id="t",status="completed")))
""",
        )
        self.assertEqual(await self.execute("codex"), (SID, "continued"))

    async def test_oversized_response_has_specific_error(self):
        self.executable(
            "codex",
            """
read()
send(id=1,result={"unexpected":"x"*(9*1024*1024)})
""",
        )
        with self.assertRaisesRegex(api.RunnerError, "exceeded the message limit"):
            await self.execute("codex")

    async def test_writable_codex_resumes_original_session_after_approval(self):
        self.ask.return_value = "Allow once"
        self.executable(
            "codex",
            """
assert read()["method"] == "initialize"
send(id=1,result={})
assert read()["method"] == "initialized"
req = read()
assert req["method"] == "thread/resume" and req["params"]["threadId"] == sid
assert req["params"]["sandbox"] == "workspace-write"
assert req["params"]["excludeTurns"] is True
if os.name == "nt": assert 'windows.sandbox="unelevated"' in sys.argv
assert req["params"]["config"]["sandbox_workspace_write"]["network_access"] is False
send(id=2,result=dict(thread=dict(id=sid),approvalPolicy="never",cwd=os.getcwd(),
                      sandbox=dict(type="workspaceWrite",networkAccess=False)))
turn = read()["params"]
assert turn["threadId"] == sid
assert turn["sandboxPolicy"]["writableRoots"] == [os.getcwd()]
send(id=3,result=dict(turn=dict(id="t")))
send(method="item/completed",params=dict(threadId=sid,turnId="t",item=dict(type="agentMessage",text="OK")))
send(method="turn/completed",params=dict(threadId=sid,turn=dict(id="t",status="completed")))
""",
        )
        self.assertEqual(await self.execute("codex", writable=True), (SID, "OK"))
        self.ask.assert_awaited_once()
        self.assertEqual(self.ask.await_args.args[1], ["Deny", "Allow once"])

    async def test_new_writable_thread_overrides_network_default(self):
        self.ask.return_value = "Allow once"
        self.executable(
            "codex",
            """
read()
send(id=1,result={})
read()
req = read()
assert req["method"] == "thread/start"
assert "excludeTurns" not in req["params"]
cfg = req["params"]["config"]["sandbox_workspace_write"]
assert cfg["writable_roots"] == []
assert cfg["exclude_tmpdir_env_var"] and cfg["exclude_slash_tmp"]
send(id=2,result=dict(thread=dict(id=sid),approvalPolicy="never",cwd=os.getcwd(),
                      sandbox=dict(type="workspaceWrite",networkAccess=cfg.get("network_access",True))))
turn=read()["params"]
assert turn["sandboxPolicy"] == dict(type="workspaceWrite",networkAccess=False,
    writableRoots=[os.getcwd()],excludeTmpdirEnvVar=True,excludeSlashTmp=True)
send(id=3,result=dict(turn=dict(id="t")))
send(method="item/completed",params=dict(threadId=sid,turnId="t",item=dict(type="agentMessage",text="OK")))
send(method="turn/completed",params=dict(threadId=sid,turn=dict(id="t",status="completed")))
""",
        )
        result = await api.run(
            "codex",
            self.cwd,
            "hello",
            None,
            self.emit,
            ask=self.ask,
            writable=True,
            confirm_writes=False,
        )
        self.ask.assert_not_awaited()
        self.assertEqual(result, (SID, "OK"))

    @patch("nightwire.gpu.supported", return_value=True)
    @patch("nightwire.gpu._launcher")
    async def test_online_start_and_resume_keep_workspace_boundary(self, launcher, _supported):
        launcher.get.return_value = "/test/nightwire-gpu"
        self.executable(
            "codex",
            """
assert any(arg.startswith("mcp_servers.nightwire_windows = ") for arg in sys.argv) == (os.name != 'nt')
assert not any("nightwire_gpu" in arg for arg in sys.argv)
if os.name != "nt": assert os.environ["PATH"].startswith("/test/nightwire-gpu:")
read()
send(id=1,result={})
read()
req=read()
assert req["params"]["config"]["sandbox_workspace_write"]["network_access"] is True
assert req["params"]["sandbox"] == "workspace-write"
send(id=2,result=dict(thread=dict(id=sid),approvalPolicy="never",cwd=os.getcwd(),
                      sandbox=dict(type="workspaceWrite",networkAccess=True)))
policy=read()["params"]["sandboxPolicy"]
assert policy == dict(type="workspaceWrite",networkAccess=True,
    writableRoots=[os.getcwd()],excludeTmpdirEnvVar=True,excludeSlashTmp=True)
send(id=3,result=dict(turn=dict(id="t")))
send(method="item/completed",params=dict(threadId=sid,turnId="t",item=dict(type="agentMessage",text="OK")))
send(method="turn/completed",params=dict(threadId=sid,turn=dict(id="t",status="completed")))
""",
        )
        for sid in (None, SID):
            result = await api.run(
                "codex",
                self.cwd,
                "hello",
                sid,
                self.emit,
                ask=self.ask,
                writable=True,
                network=True,
                windows_access=True,
                confirm_writes=False,
            )
            self.assertEqual(result, (SID, "OK"))
        self.ask.assert_not_awaited()

    @patch.dict(os.environ, WSL_INTEROP="/test/socket")
    async def test_native_host_start_and_resume(self):
        self.executable(
            "codex",
            """
assert "nightwire_windows" not in str(sys.argv)
if os.name == "nt":
    assert "WSL_INTEROP" not in os.environ
else:
    assert os.environ["WSL_INTEROP"] == "/test/socket"
    assert "/mnt/c/Windows/System32/WindowsPowerShell/v1.0" in os.environ["PATH"].split(":")
read()
send(id=1,result={})
read()
req=read()
assert req["params"]["sandbox"] == "danger-full-access"
assert "config" not in req["params"]
send(id=2,result=dict(thread=dict(id=sid),approvalPolicy="never",cwd=os.getcwd(),
                      sandbox=dict(type="dangerFullAccess")))
assert read()["params"]["sandboxPolicy"] == dict(type="dangerFullAccess")
send(id=3,result=dict(turn=dict(id="t")))
send(method="item/completed",params=dict(threadId=sid,turnId="t",item=dict(type="agentMessage",text="OK")))
send(method="turn/completed",params=dict(threadId=sid,turn=dict(id="t",status="completed")))
""",
        )
        self.ask.return_value = "Allow once"
        for sid in (None, SID):
            result = await api.run(
                "codex",
                self.cwd,
                "hello",
                sid,
                self.emit,
                ask=self.ask,
                writable=True,
                network=True,
                windows_access=True,
                full_host=True,
            )
            self.assertEqual(result, (SID, "OK"))
            host = "Windows" if os.name == "nt" else "Linux and Windows"
            self.assertIn(f"unrestricted {host}", self.ask.await_args.args[0])
        with self.assertRaisesRegex(api.RunnerError, "Full host requires"):
            await api.run(
                "codex",
                self.cwd,
                "hello",
                SID,
                self.emit,
                ask=self.ask,
                writable=True,
                network=False,
                windows_access=True,
                full_host=True,
            )

    async def test_network_mismatch_never_sends_prompt(self):
        self.ask.return_value = "Allow once"
        self.executable(
            "codex",
            """
read()
send(id=1,result={})
read()
read()
send(id=2,result=dict(thread=dict(id=sid),approvalPolicy="never",cwd=os.getcwd(),
                      sandbox=dict(type="workspaceWrite",networkAccess=True)))
""",
        )
        with patch.object(api, "_send", wraps=api._send) as send:
            with self.assertRaisesRegex(api.RunnerError, "network access"):
                await self.execute("codex", writable=True)
            self.assertNotIn(
                "turn/start", [call.args[1].get("method") for call in send.await_args_list]
            )

    async def test_claude(self):
        self.executable(
            "claude",
            """
assert '--restricted' in sys.argv and read()['request']['subtype']=='initialize'
send(type='control_response',response=dict(request_id='init',subtype='success'))
assert read()['message']['content']=='hello'
send(type='control_request',request_id='a',request=dict(subtype='can_use_tool',
     tool_name='AskUserQuestion',input=dict(questions=questions)))
assert read()['response']['response']['updatedInput']['answers']['Color?']=='Blue'
send(type='result',session_id=sid,subtype='success',result='ok')
""",
        )
        self.assertEqual(await self.execute("claude"), (SID, "ok"))

    async def test_approval_bounds(self):
        request = dict(subtype="can_use_tool", tool_name="Edit", input={"file_path": "/other"})
        self.ask.return_value = "Allow once"

        async def decision(writable):
            return (await api._permission(request, self.cwd, writable, self.ask))["behavior"]

        self.assertEqual(await decision(True), "deny")
        request["input"]["file_path"] = str(self.cwd / "app.py")
        self.assertEqual(await decision(False), "deny")
        self.ask.assert_not_called()
        self.assertEqual(await decision(True), "allow")
        self.ask.side_effect = TimeoutError
        self.assertEqual(await decision(True), "deny")
        with self.assertRaisesRegex(api.RunnerError, "declined"):
            await self.execute("codex", True)

    async def test_secret(self):
        self.assertIsNone(await api._questions([{"isSecret": True}], self.ask, codex=True))
        self.ask.assert_not_called()

    async def test_completed_question_followed_by_empty_message(self):
        self.executable(
            "codex",
            """
read()
send(id=1,result={})
read()
read()
send(id=2,result=dict(thread=dict(id=sid),approvalPolicy='never',cwd=os.getcwd(),
                      sandbox=dict(type='readOnly',networkAccess=False)))
read()
send(id=3,result=dict(turn=dict(id='t')))
def agent(t,text,qs=None):
    send(method='item/completed',params=dict(threadId=sid,turnId=t,
         item=dict(type='agentMessage',text=text,phase='final_answer',questions=qs)))
def end(t):
    send(method='turn/completed',params=dict(threadId=sid,turn=dict(id=t,status='completed')))
agent('t','Your choice?', [dict(title='Color?',options=['Blue','Red'])])
agent('t','')
end('t')
req=read()
assert req['id']==4 and 'Blue' in req['params']['input'][0]['text']
send(id=4,result=dict(turn=dict(id='u')))
agent('u','Again?', [dict(title='Another?',options=['Blue','Red'])])
end('u')
req=read()
assert req['id']==5 and 'Blue' in req['params']['input'][0]['text']
send(id=5,result=dict(turn=dict(id='v')))
agent('v','Blue')
end('v')
""",
        )
        self.assertEqual(await self.execute("codex"), (SID, "Blue"))
        self.assertEqual(self.ask.await_count, 2)
        self.ask.assert_awaited_with("Another?", ["Blue", "Red"])

    async def test_delayed_decision_and_large_question_batch(self):
        clock = asyncio.get_running_loop()
        now = clock.time
        elapsed = 0

        async def later(question, choices):
            nonlocal elapsed
            elapsed += 3600
            for _ in range(3):
                await asyncio.sleep(0)
            return choices[-1]

        options = [dict(label=str(n)) for n in range(7)]
        questions = [dict(id=str(i), question="?" * 2000, options=options) for i in range(6)]
        with (
            patch.object(clock, "slow_callback_duration", float("inf")),
            patch.object(clock, "time", side_effect=lambda: now() + elapsed),
        ):
            answers = await api._questions(questions, later, codex=True)
        self.assertEqual(answers, {str(i): {"answers": ["6"]} for i in range(6)})
