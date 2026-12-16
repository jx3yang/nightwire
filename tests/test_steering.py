"""Drive Discord text through the real subprocess adapter against a scripted Codex."""

import asyncio
import os
import sys
import unittest
from pathlib import Path
from tempfile import TemporaryDirectory
from types import SimpleNamespace
from unittest.mock import AsyncMock, Mock, patch

import discord

from nightwire.config import Config
from nightwire.discord_bot import create_client
from nightwire.manager import Manager

SID = "0199a213-81c0-7800-8aa1-bbab2a035a53"

SERVER = """
import json, sys, time
from pathlib import Path
def read(method):
    request=json.loads(input())
    assert request['method']==method
    return request
def out(**data):
    print(json.dumps(data),flush=True)
def wait(name):
    for _ in range(1000):
        if Path(name).exists():return
        time.sleep(.005)
    raise RuntimeError('timeout')
def item(text,phase):
    out(method='item/completed',params=dict(threadId=sid,turnId='turn',item=dict(type='agentMessage',phase=phase,text=text)))
def done():
    item('final','final_answer')
    out(method='turn/completed',params=dict(threadId=sid,turn=dict(id='turn',status='completed')))
def steer():
    msg=read('turn/steer')
    p=msg['params']
    assert p['threadId']==sid and p['expectedTurnId']=='turn'
    assert set(p)=={'threadId','expectedTurnId','input'}
    with open('received','a') as f: print(p['input'][0]['text'],file=f)
    return msg['id']
read('initialize')
out(id=1,result={})
read('initialized')
assert read('thread/resume')['params']['threadId']==sid
out(id=2,result=dict(thread=dict(id=sid),approvalPolicy='never',cwd=str(Path.cwd()),sandbox=dict(type='readOnly',networkAccess=False)))
text=read('turn/start')['params']['input'][0]['text']
with open('starts','a') as f: print(text,file=f)
out(id=3,result=dict(turn=dict(id='turn')))
if text!='initial':
    done()
    sys.exit()
"""


class SteeringTests(unittest.IsolatedAsyncioTestCase):
    def setUp(self):
        tmp = TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name).resolve()
        self.enterContext(patch.dict(os.environ, HOME=str(self.root), PATH=str(self.root)))
        self.config = Config(1, 2, 3, {"demo": self.root}, codex_steering=True)
        self.m = Manager(self.config, self.root / "db")
        self.m.bind(4, "codex", "demo", session=SID)
        self.client = create_client(self.config, self.m)
        self.addAsyncCleanup(self.client.close)
        parent = Mock(spec=discord.TextChannel, id=2)
        parent.guild = Mock(id=1)
        parent.permissions_for.return_value.view_channel = False
        self.thread = Mock(spec=discord.Thread, id=4)
        self.thread.parent = parent
        self.owner = Mock(id=3, bot=False)
        self.card = AsyncMock()

    async def wait(self, predicate):
        async with asyncio.timeout(4):
            while not predicate():
                await asyncio.sleep(0.005)

    async def start(self, script):
        path = self.root / "codex"
        path.write_text(f"#!{sys.executable}\nsid={SID!r}\n" + SERVER + script)
        path.chmod(0o700)
        await self.m.reply(4, "initial", self.card)
        self.task = self.m.tasks[4]
        await self.wait(lambda: 4 in self.m.live and self.m.live[4].proc)

    async def reply(self, text):
        await self.client.on_message(
            SimpleNamespace(
                channel=self.thread,
                author=self.owner,
                webhook_id=None,
                type=discord.MessageType.reply,
                content=text,
                attachments=[],
            )
        )

    def lines(self, name):
        return (self.root / name).read_text().splitlines()

    async def finish(self):
        (self.root / "finish").touch()
        self.assertIsNot(await asyncio.wait_for(self.task, 4), False)
        self.assertFalse(self.m.live)
        self.assertFalse(self.m.pending_count(4))

    async def test_public_updates_without_steering_before_final(self):
        await self.start("""
item('checking the project','commentary')
out(method='item/completed',params=dict(threadId=sid,turnId='turn',item=dict(type='reasoning',text='PRIVATE')))
out(method='item/completed',params=dict(threadId=sid,turnId='other',item=dict(type='agentMessage',phase='commentary',text='PRIVATE')))
out(method='item/started',params=dict(threadId=sid,turnId='turn',item=dict(type='commandExecution',command='PRIVATE',commandActions=[dict(type='search',query='PRIVATE')])))
out(method='item/completed',params=dict(threadId=sid,turnId='turn',item=dict(type='commandExecution',aggregatedOutput='PRIVATE',exitCode=0)))
item('running the tests','commentary')
wait('finish')
done()
""")
        await self.wait(
            lambda: any("running the tests" in c.args[0] for c in self.card.await_args_list)
        )
        self.assertFalse(self.task.done())
        messages = [c.args[0] for c in self.card.await_args_list]
        self.assertEqual(
            [m.splitlines()[-1] for m in messages if "· Update" in m],
            ["checking the project", "running the tests"],
        )
        self.assertIn("Searching files…", messages)
        self.assertNotIn("PRIVATE", str(messages))
        await self.finish()
        self.assertEqual(self.card.await_args.args[0], "final")

    async def test_two_replies_and_update_before_completion(self):
        await self.start("""
for _ in range(2):
    ident=steer()
    out(id=ident,result=dict(turnId='turn'))
item('quick reply','commentary')
wait('finish')
done()
""")
        self.owner.id = 99
        await self.reply("stranger")
        self.owner.id = 3
        await self.reply("first")
        await self.reply("second")
        await self.wait(lambda: any("quick reply" in c.args[0] for c in self.card.await_args_list))
        self.assertFalse(self.task.done())
        self.assertEqual(self.lines("received"), ["first", "second"])
        self.assertIn("live replies", self.m.status(4))
        await self.finish()
        self.assertEqual(self.lines("starts"), ["initial"])
        self.assertEqual(self.m._thread(4)["session"], SID)

    async def test_rejection_after_completion_preserves_order(self):
        await self.start("""
ident=steer()
wait('finish')
done()
out(id=ident,error=dict(code=-32600,message='private reason'))
""")
        await self.reply("one")
        await self.reply("two")
        await self.finish()
        self.assertEqual(self.lines("starts"), ["initial", "one", "two"])
        self.assertNotIn("private reason", str(self.card.await_args_list))

    async def test_no_ack_does_not_replay(self):
        await self.start("""
steer()
done()
""")
        await self.reply("maybe")
        await self.finish()
        self.assertEqual(self.lines("starts"), ["initial"])
        self.assertIn("did not confirm", str(self.card.await_args_list))

    async def test_explicit_queue_preserves_turn_boundary(self):
        await self.start("wait('finish')\ndone()")
        interaction = SimpleNamespace(
            guild_id=1,
            user=self.owner,
            channel=self.thread,
            response=AsyncMock(),
            edit_original_response=AsyncMock(),
        )
        cmd = self.client.tree.get_command("queue", guild=self.client.guild_scope)
        await cmd.callback(interaction, prompt="later")
        self.assertEqual(self.m.pending(4), ["later"])
        await self.finish()
        self.assertEqual(self.lines("starts"), ["initial", "later"])

    async def test_restart_holds_followups(self):
        await self.start("wait('finish')\ndone()")
        self.m.begin_drain()
        await self.reply("later")
        (self.root / "finish").touch()
        self.assertFalse(await asyncio.wait_for(self.m.quiesce(), 4))
        self.assertEqual(self.m.pending(4), ["later"])
        self.assertEqual(self.lines("starts"), ["initial"])

    async def test_stop_during_steer(self):
        await self.start("steer()\nwait('finish')")
        await self.reply("once")
        await self.wait(lambda: (self.root / "received").exists())
        await self.m.stop(4)
        self.assertFalse(self.m.live)
        self.assertFalse(self.m.pending_count(4))
        self.assertEqual(self.lines("starts"), ["initial"])

        await self.m.reply(4, "fresh", self.card, steer=True)
        self.assertIsNot(await asyncio.wait_for(self.m.tasks[4], 4), False)
        self.assertEqual(self.lines("starts"), ["initial", "fresh"])

    async def test_immediate_rejection_restores_next_turn(self):
        await self.start("""
ident=steer()
out(id=ident,error=dict(code=-32601,message='unsupported'))
wait('finish')
done()
""")
        await self.reply("later")
        await self.wait(lambda: self.m.pending_count(4) == 1)
        self.assertEqual(self.m.pending(4), ["later"])
        await self.finish()
        self.assertEqual(self.lines("starts"), ["initial", "later"])

    async def test_pending_button_does_not_steer(self):
        await self.start("wait('finish')\ndone()")
        self.m.live[4].paused = True
        await self.reply("not approval")
        self.assertEqual(self.m.pending(4), ["not approval"])
        await self.finish()
        self.assertEqual(self.lines("starts"), ["initial", "not approval"])
