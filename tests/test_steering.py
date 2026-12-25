"""Drive Discord replies through the real subprocess adapter against a scripted Codex."""

import asyncio
import json
import os
import sys
import unittest
from pathlib import Path
from tempfile import TemporaryDirectory
from types import SimpleNamespace
from unittest.mock import AsyncMock, Mock, patch

import discord

from nightwire.config import Config
from nightwire.controls import Card
from nightwire.discord_bot import create_client
from nightwire.manager import Manager
from nightwire.media import Screenshot
from tests.cli import fake_cli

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
    assert set(p)=={'threadId','expectedTurnId','input','clientUserMessageId'}
    with open('received','a') as f: print(p['input'][0]['text'],file=f)
    return msg['id']
read('initialize')
out(id=1,result={})
read('initialized')
assert read('thread/resume')['params']['threadId']==sid
out(id=2,result=dict(thread=dict(id=sid),approvalPolicy='never',cwd=str(Path.cwd()),sandbox=dict(type='readOnly',networkAccess=False)))
inputs=read('turn/start')['params']['input']
text=inputs[0]['text']
if len(inputs)>1:
    Path('retry-image').write_bytes(Path(inputs[1]['path']).read_bytes())
with open('starts','a') as f: print(text,file=f)
out(id=3,result=dict(turn=dict(id='turn')))
if text!='initial':
    done()
    sys.exit()
"""


class SteeringTests(unittest.IsolatedAsyncioTestCase):
    def setUp(self):
        fake_cli(self)
        self.state_folder = Path(self.enterContext(TemporaryDirectory())).resolve()
        tmp = TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name).resolve()
        self.enterContext(
            patch.dict(os.environ, HOME=str(self.root), USERPROFILE=str(self.root), PATH=str(self.root))
        )
        self.config = Config(1, 2, 3, codex_steering=True)
        self.m = Manager(self.config, self.state_folder / "db")
        self.m.bind(4, "codex", self.root, session=SID, mode="read")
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

    async def reply(self, text, attachments=(), mid=None):
        await self.client.on_message(
            SimpleNamespace(
                channel=self.thread,
                id=mid,
                author=self.owner,
                webhook_id=None,
                type=discord.MessageType.reply,
                content=text,
                attachments=attachments,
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
        counts = dict(self.m.db.execute("SELECT name,count(*) FROM metrics GROUP BY name"))
        self.assertEqual(counts["first_text"], 1)
        self.assertEqual(counts["steer"], 2)
        self.assertEqual(counts["dispatch"], 1)
        self.assertEqual(self.lines("starts"), ["initial"])
        self.assertEqual(self.m._thread(4)["session"], SID)

    async def test_screenshot_steers_after_decision_and_survives_ack(self):
        await self.start("""
msg=read('turn/steer')
p=msg['params']
assert p['threadId']==sid and p['expectedTurnId']=='turn'
text,image=p['input']
assert text['text']=='check this' and image['type']=='localImage'
path=Path(image['path'])
Path('image-path').write_text(str(path))
out(id=msg['id'],result=dict(turnId='turn'))
ident=steer()
assert path.read_bytes().hex()=='89504e470d0a1a0a01'
out(id=ident,result=dict(turnId='turn'))
wait('finish')
done()
""")
        data = b"\x89PNG\r\n\x1a\n\x01"
        attachment = Mock(filename="test.png", size=len(data), read=AsyncMock(return_value=data))
        live = self.m.live[4]
        live.paused = True
        await self.reply("check this", [attachment])
        await self.reply("and this")
        self.assertEqual(self.m.pending(4), [Screenshot("check this", data, "png"), "and this"])
        live.resume()
        await self.wait(lambda: (self.root / "received").exists())
        path = Path((self.root / "image-path").read_text())
        self.assertEqual(path.read_bytes(), data)
        await self.finish()
        self.assertFalse(path.exists())
        self.assertEqual(self.lines("received"), ["and this"])
        self.assertEqual(self.lines("starts"), ["initial"])

    async def test_image_only_live_reply(self):
        await self.start("""
msg=read('turn/steer')
text,image=msg['params']['input']
assert text['text']=='[Image attached without a caption.]'
assert image['type']=='localImage' and Path(image['path']).read_bytes().hex()=='ffd8ff01'
out(id=msg['id'],result=dict(turnId='turn'))
wait('finish')
done()
""")
        data = b"\xff\xd8\xff\x01"
        attachment = Mock(filename="pic.jpeg", size=len(data), read=AsyncMock(return_value=data))
        await self.reply("", [attachment])
        await self.wait(lambda: "Codex accepted" in str(self.card.await_args_list))
        await self.finish()
        self.assertEqual(self.lines("starts"), ["initial"])

    async def test_mixed_files_steer_and_survive_ack(self):
        await self.start("""
msg=read('turn/steer')
text,image=msg['params']['input']
files=json.loads(text['text'].splitlines()[-1])
assert files[0]['content']=='details'
assert image['type']=='localImage' and image['path']==files[1]['path']
paths=[Path(f['path']) for f in files[1:]]
out(id=msg['id'],result=dict(turnId='turn'))
follow=read('turn/steer')
assert json.loads(follow['params']['input'][0]['text'].splitlines()[-1])[0]['content']=='appendix'
assert [p.read_bytes().hex() for p in paths]==['ffd8ff01','4f67675300']
Path('paths').write_text(json.dumps([str(p) for p in paths]))
out(id=follow['id'],result=dict(turnId='turn'))
wait('finish')
done()
""")
        files = [
            Mock(filename=name, size=len(data), read=AsyncMock(return_value=data))
            for name, data in [
                ("details.txt", b"details"),
                ("pic.jpg", b"\xff\xd8\xff\x01"),
                ("mix.ogg", b"OggS\x00"),
            ]
        ]
        await self.reply("compare", files)
        await self.reply(
            "", [Mock(filename="message.txt", size=8, read=AsyncMock(return_value=b"appendix"))]
        )
        await self.wait(lambda: (self.root / "paths").exists())
        paths = [Path(p) for p in json.loads((self.root / "paths").read_text())]
        await self.finish()
        self.assertFalse(any(p.exists() for p in paths))
        self.assertEqual(self.lines("starts"), ["initial"])

    async def test_ogg_file_and_real_voice_steer_distinctly(self):
        await self.start("""
msg=read('turn/steer')
entry=json.loads(msg['params']['input'][0]['text'].splitlines()[-1])[0]
assert entry['filename']=='mix.ogg' and Path(entry['path']).read_bytes().hex()=='4f67675300'
out(id=msg['id'],result=dict(turnId='turn'))
voice=read('turn/steer')
assert voice['params']['input'][0]['text']=='spoken text'
out(id=voice['id'],result=dict(turnId='turn'))
wait('finish')
done()
""")

        def upload(voice):
            return Mock(
                filename="mix.ogg",
                size=5,
                read=AsyncMock(return_value=b"OggS\x00"),
                is_voice_message=Mock(return_value=voice),
            )

        await self.reply("inspect", [upload(False)])
        self.client.config = Config(1, 2, 3, voice_model="/models/demo")
        with patch("nightwire.presentation._transcribe", return_value="spoken text") as transcribe:
            await self.reply("", [upload(True)])
            transcribe.assert_called_once_with(b"OggS\x00", "/models/demo")
        await self.wait(
            lambda: sum("Codex accepted" in str(c) for c in self.card.await_args_list) == 2
        )
        await self.finish()
        self.assertEqual(self.lines("starts"), ["initial"])

    async def test_staged_non_image_still_requests_a_separate_turn(self):
        await self.start("wait('finish')\ndone()")
        mid = self.m.cursor(4) + 1
        self.m.stage_files(4, mid, [("report.txt", b"summary")])
        await self.reply("!send read report", mid=mid + 1)
        self.assertEqual(self.m.pending(4)[0].files, [("report.txt", b"summary")])
        await self.finish()
        self.assertEqual(self.lines("starts")[:2], ["initial", "read report"])

    async def test_declined_file_queues_original_bytes(self):
        await self.start("""
msg=read('turn/steer')
entry=json.loads(msg['params']['input'][0]['text'].splitlines()[-1])[0]
assert Path(entry['path']).read_bytes()==b'%PDF-example'
out(id=msg['id'],error=dict(code=-32600))
wait('finish')
done()
""")
        data = b"%PDF-example"
        await self.reply(
            "inspect",
            [Mock(filename="draft.pdf", size=len(data), read=AsyncMock(return_value=data))],
        )
        await self.wait(lambda: "declined live input" in str(self.card.await_args_list))
        self.assertEqual(self.m.pending(4)[0].files, [("draft.pdf", data)])
        await self.finish()
        self.assertEqual(self.lines("starts")[:2], ["initial", "inspect"])

    async def test_ten_images_share_one_steer(self):
        await self.start("""
msg=read('turn/steer')
entries=msg['params']['input']
assert len(entries)==11
assert all(x['type']=='localImage' for x in entries[1:])
assert [Path(x['path']).read_bytes()[-1] for x in entries[1:]]==list(range(10))
out(id=msg['id'],result=dict(turnId='turn'))
wait('finish')
done()
""")
        files = [
            Mock(
                filename="copy.jpg",
                size=4,
                read=AsyncMock(return_value=b"\xff\xd8\xff" + bytes([n])),
            )
            for n in range(10)
        ]
        await self.reply("compare", files)
        await self.wait(lambda: "Codex accepted" in str(self.card.await_args_list))
        await self.finish()
        self.assertEqual(self.lines("starts"), ["initial"])

    async def test_declined_screenshot_retries_with_image(self):
        await self.start("""
msg=read('turn/steer')
assert msg['params']['input'][1]['type']=='localImage'
out(id=msg['id'],error=dict(code=-32600))
wait('finish')
done()
""")
        data = b"\xff\xd8\xfftest"
        attachment = Mock(filename="test.jpg", size=len(data), read=AsyncMock(return_value=data))
        await self.reply("inspect", [attachment])
        await self.wait(lambda: self.m.pending_count(4) == 1)
        self.assertEqual(self.m.pending(4), [Screenshot("inspect", data, "jpeg")])
        await self.finish()
        self.assertEqual((self.root / "retry-image").read_bytes(), data)
        self.assertEqual(self.lines("starts"), ["initial", "inspect"])

    async def test_receipt_edits_only_for_correlated_turn_entry(self):
        await self.start("""
msg=read('turn/steer')
cid=msg['params']['clientUserMessageId']
out(id=msg['id'],result=dict(turnId='turn'))
def entry(client,thread=sid,turn='turn',method='item/started'):
    out(method=method,params=dict(threadId=thread,turnId=turn,item=dict(type='userMessage',clientId=client,content=[])))
entry(cid,thread='wrong')
entry(cid,turn='wrong')
entry(None)
entry('unknown')
item('still working','commentary')
wait('match')
entry(cid)
entry(cid,method='item/completed')
wait('finish')
done()
""")
        live = self.m.live[4]
        live.send = Card(self.thread, self.config, self.m)
        self.thread.send = AsyncMock()
        mid = self.m.cursor(4) + 1
        await self.reply("private follow-up", mid=mid)
        await self.wait(lambda: "still working" in str(self.card.await_args_list))
        self.thread.get_partial_message.assert_called_once_with(mid)
        self.thread.send.assert_awaited_once()
        notice = self.thread.send.await_args
        self.assertTrue(notice.kwargs["silent"])
        self.assertFalse(notice.kwargs["allowed_mentions"].replied_user)
        self.assertIn("Codex accepted <t:", notice.args[0])
        self.assertIn("Turn entry unconfirmed", notice.args[0])
        message = self.thread.send.return_value
        message.edit.assert_not_awaited()
        (self.root / "match").touch()
        await self.wait(lambda: message.edit.await_count)
        await self.finish()
        message.edit.assert_awaited_once()
        content = message.edit.await_args.kwargs["content"]
        self.assertIn("Recorded in this turn <t:", content)
        self.assertIn("Action unverified", content)
        self.assertNotIn("private follow-up", str(self.thread.send.mock_calls))
        self.assertFalse(live.receipts)

    async def test_identical_messages_and_event_before_ack(self):
        await self.start("""
a=read('turn/steer')
out(id=a['id'],result=dict(turnId='turn'))
b=read('turn/steer')
cid=b['params']['clientUserMessageId']
assert a['params']['clientUserMessageId']!=cid
out(method='item/completed',params=dict(threadId=sid,turnId='turn',item=dict(type='userMessage',clientId=cid)))
out(id=b['id'],result=dict(turnId='turn'))
wait('finish')
done()
""")
        await self.reply("same")
        await self.reply("same")
        await self.wait(lambda: "Recorded in this turn" in str(self.card.await_args_list))
        await self.finish()
        notices = [c.args[0] for c in self.card.await_args_list if "Codex accepted" in c.args[0]]
        self.assertEqual(len(notices), 2)
        self.assertIn("unconfirmed", notices[0])
        self.assertIn("Recorded in this turn", notices[1])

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

    async def test_followups_during_working_card_delivery(self):
        from nightwire.manager import deliver

        async def delayed_card(send, method, *args):
            if method == "start":
                await self.reply("during card")
            await deliver(send, method, *args)

        with patch("nightwire.manager.deliver", delayed_card):
            await self.start("""
for _ in range(2):
    out(id=steer(),result=dict(turnId='turn'))
wait('finish')
done()
""")
            await self.reply("after card")
            self.assertLessEqual(self.m.pending_count(4), 1)
            await self.wait(lambda: (self.root / "received").exists() and len(self.lines("received")) == 2)
            await self.finish()
        self.assertEqual(self.lines("received"), ["during card", "after card"])
        self.assertEqual(self.lines("starts"), ["initial"])

    async def test_flush_waits_for_decision_then_steers_in_order(self):
        await self.start("""
for _ in range(2):
    out(id=steer(),result=dict(turnId='turn'))
wait('finish')
done()
""")
        interaction = SimpleNamespace(
            guild_id=1, user=self.owner, channel=self.thread, response=AsyncMock(),
            edit_original_response=AsyncMock(),
        )
        command = self.client.tree.get_command("queue", guild=self.client.guild_scope)
        await command.callback(interaction, prompt="separate")
        await self.reply("second")
        self.m.live[4].paused = True
        await command.callback(interaction, flush=True)
        self.assertEqual(self.m.pending_count(4), 2)
        self.m.live[4].resume()
        await command.callback(interaction, flush=True)
        await self.wait(lambda: (self.root / "received").exists() and len(self.lines("received")) == 2)
        await self.finish()
        self.assertEqual(self.lines("received"), ["separate", "second"])
        self.assertEqual(self.lines("starts"), ["initial"])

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
        self.m.live[4].paused = True
        await self.reply("after separate turn")
        self.m.live[4].resume()
        self.assertEqual(self.m.pending(4), ["later", "after separate turn"])
        await self.finish()
        self.assertEqual(self.lines("starts"), ["initial", "later", "after separate turn"])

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

    async def test_waits_for_entire_answer_batch_before_steering_in_order(self):
        answers = asyncio.Queue()

        async def choose(*args):
            return await answers.get()

        self.card.ask.side_effect = choose
        await self.start("""
wait('ask')
qs=[dict(id=k,question=k,options=[dict(label='yes'),dict(label='no')]) for k in ['a','b']]
out(id=11,method='item/tool/requestUserInput',params=dict(threadId=sid,turnId='turn',questions=qs))
response=json.loads(input())
assert response == dict(id=11,result=dict(answers={'a':dict(answers=['yes']),'b':dict(answers=['no'])}))
for _ in range(2):
    ident=steer()
    out(id=ident,result=dict(turnId='turn'))
wait('finish')
done()
""")
        (self.root / "ask").touch()
        await self.wait(lambda: self.card.ask.await_count == 1)
        await self.reply("first")
        self.assertIn("Waiting for your decision", str(self.card.await_args_list))
        answers.put_nowait("yes")
        await self.wait(lambda: self.card.ask.await_count == 2)
        await self.reply("second")
        self.assertEqual(self.m.pending(4), ["first", "second"])
        self.assertFalse((self.root / "received").exists())
        answers.put_nowait("no")
        await self.wait(
            lambda: (
                "Codex accepted" in str(self.card.await_args_list)
                and (self.root / "received").exists()
                and len(self.lines("received")) == 2
            )
        )
        self.assertEqual(self.lines("received"), ["first", "second"])
        self.assertEqual(self.m.pending(4), [])
        await self.finish()
        self.assertEqual(self.lines("starts"), ["initial"])

    async def test_completed_question_steers_to_new_turn_id(self):
        release = asyncio.Event()

        async def choose(*args):
            await release.wait()
            return "yes"

        self.card.ask.side_effect = choose
        await self.start("""
wait('ask')
q=dict(title='Continue?',options=['yes','no'])
out(method='item/completed',params=dict(threadId=sid,turnId='turn',item=dict(type='agentMessage',text='Choose',questions=[q])))
out(method='turn/completed',params=dict(threadId=sid,turn=dict(id='turn',status='completed')))
follow=read('turn/start')
assert 'yes' in follow['params']['input'][0]['text']
out(id=follow['id'],result=dict(turn=dict(id='continuation')))
msg=read('turn/steer')
assert msg['params']['expectedTurnId']=='continuation'
assert msg['params']['input'][0]['text']=='more'
out(id=msg['id'],result=dict(turnId='continuation'))
wait('finish')
out(method='item/completed',params=dict(threadId=sid,turnId='continuation',item=dict(type='agentMessage',phase='final_answer',text='complete')))
out(method='turn/completed',params=dict(threadId=sid,turn=dict(id='continuation',status='completed')))
""")
        (self.root / "ask").touch()
        await self.wait(lambda: self.card.ask.await_count == 1)
        await self.reply("more")
        self.assertEqual(self.m.pending(4), ["more"])
        release.set()
        await self.wait(lambda: "Codex accepted" in str(self.card.await_args_list))
        await self.finish()
        self.assertEqual(self.lines("starts"), ["initial"])

    async def write_decision(self, choice):
        await self.m.terminate(4)
        self.m.codex_network(False)
        if os.name != "nt":
            await self.m.set_windows(None, False)
        self.m.bind(4, "codex", self.root, session=SID, mode="ask")

        async def decide(*args):
            await self.reply("not approval")
            self.assertEqual(self.m.pending(4), ["not approval"])
            self.assertFalse((self.root / "starts").exists())
            return choice

        self.card.ask.side_effect = decide

    async def test_approved_writes_steer_on_start(self):
        await self.write_decision("Allow once")
        with patch(__name__ + ".SERVER", SERVER.replace("readOnly", "workspaceWrite")):
            await self.start("""
ident=steer()
out(id=ident,result=dict(turnId='turn'))
wait('finish')
done()
""")
        await self.wait(lambda: "Codex accepted" in str(self.card.await_args_list))
        await self.finish()
        self.assertEqual(self.lines("received"), ["not approval"])
        self.assertEqual(self.lines("starts"), ["initial"])

    async def test_denied_writes_hold_followup_without_launch(self):
        await self.write_decision("Deny")
        with patch("nightwire.interactive._spawn") as spawn:
            await self.m.reply(4, "initial", self.card)
            self.assertFalse(await self.m.tasks[4])
            spawn.assert_not_called()
        self.assertEqual(self.m.pending(4), ["not approval"])
        self.assertIn("Queued replies held", str(self.card.await_args_list))
