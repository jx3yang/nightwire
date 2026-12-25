import asyncio
import json
import os
import re
import sys
import unittest
from datetime import datetime, timedelta
from decimal import Decimal
from pathlib import Path
from tempfile import TemporaryDirectory
from types import SimpleNamespace
from unittest.mock import AsyncMock, Mock, patch
from uuid import uuid4

import discord

from nightwire import credits, usage
from nightwire.clockwork import reporting, tick
from nightwire.config import Config
from nightwire.discord_bot import create_client
from nightwire.manager import Manager, UserError


class UsageTests(unittest.IsolatedAsyncioTestCase):
    def setUp(self):
        self.state_folder = Path(self.enterContext(TemporaryDirectory())).resolve()
        tmp = TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.home = Path(tmp.name).resolve()
        self.enterContext(patch.dict(os.environ, HOME=str(self.home), USERPROFILE=str(self.home)))
        self.sid = str(uuid4())
        self.cfg = Config(1, 2, 3, codex_hourly=True, codex_steering=False)
        self.channel = Mock(spec=discord.TextChannel, id=2)
        self.channel.guild = Mock(id=1)
        self.channel.permissions_for.return_value.view_channel = False
        self.thread = Mock(spec=discord.Thread, id=4)
        self.thread.parent = self.channel
        self.i = SimpleNamespace(
            guild_id=1,
            user=Mock(id=3, bot=False),
            channel=self.channel,
            response=AsyncMock(),
            edit_original_response=AsyncMock(),
        )
        self.open()
        self.manager.bind(4, "codex", self.home, session=self.sid, mode="read")
        self.path = self.home / ".codex/sessions/2026/01/01" / f"rollout-test-{self.sid}.jsonl"
        self.path.parent.mkdir(parents=True)
        self.append("session_meta", id=self.sid, cwd=str(self.home))
        self.append("turn_context", model="demo-model")
        self.append(
            "event_msg",
            type="token_count",
            info=dict(
                last_token_usage=dict(total_tokens=250, input_tokens=240, output_tokens=10),
                total_token_usage=dict(total_tokens=50000),
                model_context_window=1000,
            ),
        )

    def open(self):
        self.manager = Manager(self.cfg, self.state_folder / "db")
        self.client = create_client(self.cfg, self.manager)
        self.client.get_channel = {2: self.channel, 4: self.thread}.get
        self.addAsyncCleanup(self.client.close)

    def append(self, kind, **payload):
        with self.path.open("a") as stream:
            print(json.dumps(dict(type=kind, payload=payload)), file=stream)

    async def command(self, name, **kwargs):
        cmd = self.client.tree.get_command(name, guild=self.client.guild_scope)
        await cmd.callback(self.i, **kwargs)
        if self.i.edit_original_response.await_args:
            return self.i.edit_original_response.await_args.kwargs["content"]

    async def test_system_metrics_and_update_across_restart(self):
        from nightwire import telemetry

        telemetry.record(self.manager, update_pending=telemetry.time.time() - 90)
        await self.client.close()
        self.open()
        telemetry.online(self.manager)
        telemetry.online(self.manager)
        self.assertEqual(self.manager.db.execute(
            "SELECT COUNT(*) FROM metrics WHERE name='update_ready'"
        ).fetchone()[0], 1)
        telemetry.record(self.manager, nw_rss=42, nw_cpu=1.25, child_rss=160,
                         host_used=4096, host_total=8192, loop=.05)
        for ms in range(1, 21):
            telemetry.record(self.manager, intake=ms / 1000)
        health = await self.command("health")
        image = self.i.edit_original_response.await_args.kwargs["attachments"][0]
        self.assertEqual(image.fp.read(8), b"\x89PNG\r\n\x1a\n")
        self.assertIn("42.0 MiB RSS", health)
        self.assertIn("160.0 MiB RSS", health)
        self.assertIn("Message intake 10/19 (20)", health)
        self.assertIn("Latest update request", health)
        self.assertLess(len(health), 2000)
        with patch("nightwire.usage.account", return_value="57% left"):
            await tick(self.client, 100)
            await tick(self.client, 3600)
        post = self.channel.send.await_args.args[0]
        self.assertIn("57% left", post)
        chart = self.channel.send.await_args.kwargs["file"]
        self.assertEqual(chart.filename, "nightwire-health.png")
        self.assertIn("CPU 1.25%", post)
        self.assertIn("Slash ACK", post)
        self.assertNotIn("Running `", post)
        self.assertLess(len(post), 2000)

    async def test_health_chart_window_and_fallback(self):
        from nightwire import health_chart
        self.manager.db.execute("INSERT INTO metrics VALUES (?,?,?)",
                                (datetime.now().timestamp() - 7200, "nw_rss", 111))
        self.assertIsNone(await health_chart.chart(self.manager))
        await self.command("health", hours=24)
        self.assertIn("attachments", self.i.edit_original_response.await_args.kwargs)
        error = discord.Forbidden(Mock(status=403), "Attachments unavailable")
        self.i.edit_original_response.side_effect = [error, None]
        await self.command("health")
        self.assertNotIn("attachments", self.i.edit_original_response.await_args.kwargs)
        with patch("nightwire.usage.account", return_value="57% left"):
            await tick(self.client, 100)
            self.channel.send.side_effect = [error, None]
            await tick(self.client, 3600)
            self.assertEqual(self.channel.send.await_count, 2)
            self.assertNotIn("file", self.channel.send.await_args.kwargs)
            self.assertIn("57% left", self.channel.send.await_args.args[0])

    async def test_context_overview_status_and_detail(self):
        self.append("response_item", text="private transcript")
        self.append("event_msg", type="token_count", info=None)
        with self.path.open("a") as f:
            f.write('{"broken":')
        overview = await self.command("context")
        self.assertIn("<#4>", overview)
        self.i.channel = self.thread
        for result in (overview, await self.command("status"), await self.command("context")):
            self.assertIn("25.0% used", result)
            self.assertIn("75.0% left", result)
            self.assertNotIn("private transcript", result)
            self.assertNotIn(self.sid, result)
        self.assertIn("50,000", result)
        self.assertIn("750 free", result)
        self.assertIn("demo-model", result)

    async def test_compaction_missing_and_wrong_path(self):
        self.assertNotIn("250 /", usage.context_line("codex", self.sid, self.home / "other"))
        self.append("compacted")
        self.assertIn("No recent", await usage.context(self.manager, 4))
        self.path.unlink()
        self.assertIn("No recent", await usage.context(self.manager, 4))
        self.assertIn("pending", usage.context_line("codex", None, self.home))

    async def test_compare_peer_counts_claude_cache(self):
        peer = str(uuid4())
        self.manager.db.execute("INSERT INTO peers VALUES (?,?)", ("4", peer))
        path = (
            self.home
            / ".claude/projects"
            / re.sub("[^a-zA-Z0-9]", "-", str(self.home))
            / (peer + ".jsonl")
        )
        path.parent.mkdir(parents=True)
        path.write_text(
            json.dumps(
                dict(
                    type="assistant",
                    cwd=str(self.home),
                    sessionId=peer,
                    message=dict(
                        model="claude-test",
                        usage=dict(
                            input_tokens=1,
                            cache_read_input_tokens=2,
                            cache_creation_input_tokens=3,
                            output_tokens=4,
                        ),
                    ),
                )
            )
        )
        result = await usage.context(self.manager, 4)
        self.assertIn("Claude", result)
        self.assertIn("10 tokens · window unknown", result)
        self.assertIn("25.0% used", result)

    def test_usage_windows_only_show_codex_and_valid_percentages(self):
        windows = dict(
            primary=dict(usedPercent=30, windowDurationMins=300, resetsAt=9999),
            secondary=dict(usedPercent=83, windowDurationMins=10080, resetsAt=99999),
        )
        data = dict(rateLimitsByLimitId=dict(codex=windows), accountId="private")
        result = usage.format_limits(data, 1)
        for value in ("5h", "70% left", "Weekly", "17% left", "<t:9999:R>"):
            self.assertIn(value, result)
        self.assertNotIn("private", result)
        self.assertNotIn("5h", usage.format_limits(data, 10000))
        windows["secondary"]["usedPercent"] = -1
        self.assertIsNone(usage.format_limits(data, 10000))
        self.assertIsNone(usage.format_limits(dict(rateLimits=dict(limitId="other", **windows)), 1))

    def test_weekly_pace_uses_exact_time_until_reset(self):
        now = 1000000
        window = dict(usedPercent=57, windowDurationMins=10080, resetsAt=now + 325020)
        data = dict(rateLimits=dict(primary=window))
        result = usage.format_limits(data, now)
        self.assertIn("`█████████│██░░░░░░░░░`", result)
        for part in ("10.7 points over pace", "57% used", "46.3% target", "11.4% per day left"):
            self.assertIn(part, result)
        window.update(usedPercent=10, resetsAt=now + 6 * 86400)
        self.assertIn("4.3 points under pace", usage.format_limits(data, now))
        window.update(usedPercent=15)
        self.assertIn("On pace", usage.format_limits(data, now))
        window.update(usedPercent=100, resetsAt=now + 1)
        result = usage.format_limits(data, now)
        self.assertIn("quota exhausted", result)
        self.assertNotIn("per day", result)
        self.assertIsNone(usage.format_limits(data, now + 1))

    def test_pace_marker_preserves_the_whole_bar(self):
        for used, seconds, bar in (
            (0, 7 * 86400, "│" + "░" * 20),
            (25, 84 * 3600, "█" * 5 + "░" * 5 + "│" + "░" * 10),
            (50, 84 * 3600, "█" * 10 + "│" + "░" * 10),
            (100, 1, "█" * 20 + "│"),
        ):
            with self.subTest(used=used):
                self.assertIn(f"`{bar}`", usage._weekly_pace(used, seconds))

    def test_pace_requires_a_valid_weekly_reset(self):
        for mins, reset in (
            (10080, None),
            (10080, True),
            (10080, 604802),
            (300, 1000),
            (1440, 4000),
        ):
            window = dict(usedPercent=50, windowDurationMins=mins, resetsAt=reset)
            result = usage.format_limits(dict(rateLimits=dict(secondary=window)), 1)
            self.assertIn("50% left", result)
            self.assertNotIn("target", result)

    async def test_account_protocol_no_turn(self):
        from tests.cli import fake_cli

        fake_cli(self)
        exe = self.home / "codex"
        exe.write_text(f"""#!{sys.executable}
import sys,os,json
assert 'DISCORD_TOKEN' not in os.environ
assert sys.argv[-2:] == ['app-server','--stdio']
def read():return json.loads(input())
assert read()['method']=='initialize'
print(json.dumps(dict(id=1,result={{}})),flush=True)
assert read()['method']=='initialized'
assert read()['method']=='account/rateLimits/read'
print(json.dumps(dict(id=2,result=dict(rateLimits=dict(primary=dict(usedPercent=43,windowDurationMins=10080))))),flush=True)
""")
        exe.chmod(0o700)
        with patch.dict(os.environ, PATH=str(self.home), DISCORD_TOKEN="private"):
            self.assertIn("57% left", await usage.account())
        with patch("nightwire.usage._read_limits", side_effect=TimeoutError):
            self.assertIsNone(await usage.account())

    async def test_hourly_private_non_burst_restart_and_toggle(self):
        with patch("nightwire.usage.account", return_value="57% left") as account:
            await tick(self.client, 100)
            self.channel.send.assert_not_awaited()
            self.channel.permissions_for.return_value.view_channel = True
            await tick(self.client, 3600)
            account.assert_not_awaited()
            self.channel.permissions_for.return_value.view_channel = False
            await tick(self.client, 3610)
            self.channel.send.assert_awaited_once()
            self.assertFalse(self.channel.send.await_args.kwargs["allowed_mentions"].everyone)
            await self.client.close()
            self.open()
            await tick(self.client, 3620)
            self.channel.send.assert_awaited_once()
            await tick(self.client, 20000)
            await tick(self.client, 20030)
            self.assertEqual(self.channel.send.await_count, 2)
            self.assertIn("off", await self.command("usage", hourly=False))
            await tick(self.client, 24000)
            self.assertEqual(self.channel.send.await_count, 2)
            self.assertIn("57% left", await self.command("usage", hourly=True))
            self.assertTrue(reporting(self.manager, 24000))

    async def test_disable_or_visibility_change_during_lookup(self):
        async def change():
            self.channel.permissions_for.return_value.view_channel = True
            return "anything"

        reporting(self.manager, 100)
        with patch("nightwire.usage.account", side_effect=change):
            await tick(self.client, 3601)
        self.channel.send.assert_not_awaited()
        self.channel.permissions_for.return_value.view_channel = False

        async def disable():
            reporting(self.manager, 3605, False)
            return "anything"

        with patch("nightwire.usage.account", side_effect=disable):
            await tick(self.client, 3605)
        self.channel.send.assert_not_awaited()

    async def test_concurrent_ticks_and_outage(self):
        with patch("nightwire.usage.account", side_effect=[None, None, None, "fresh"]):
            await tick(self.client, 10)
            await tick(self.client, 3600)
            self.assertIn("unavailable", self.channel.send.await_args.args[0])
            await tick(self.client, 7200)
            self.assertEqual(self.channel.send.await_count, 2)
            self.assertIn("System health", self.channel.send.await_args.args[0])
            self.assertNotIn("Live limits unavailable", self.channel.send.await_args.args[0])
            await tick(self.client, 10800)
            await tick(self.client, 14400)
            self.assertEqual(self.channel.send.await_count, 4)
        with patch("nightwire.usage.account", return_value="fresh"):
            await asyncio.gather(tick(self.client, 18000), tick(self.client, 18000))
        self.assertEqual(self.channel.send.await_count, 5)

    async def test_api_grant_on_hourly_report_and_clear(self):
        when = datetime(2030, 4, 3, 12)
        now = int(when.timestamp())
        renewal = "2030-04-10"
        with (
            patch("nightwire.usage.account", return_value="57% left"),
            patch("nightwire.discord_bot.time", return_value=now),
        ):
            text = await self.command("usage", api_balance=42.50, renews=renewal)
            self.assertIn("$42.50", text)
            self.assertIn("manual", text)
            self.assertIn("in 7 days", text)
            await self.client.close()
            self.open()
            await tick(self.client, now + 3600)
            sent = self.channel.send.await_args.args[0]
            self.assertIn("57% left", sent)
            self.assertIn("$42.50", sent)
            self.assertIn(renewal, sent)
            text = await self.command("usage", clear_api=True)
            self.assertNotIn("$42.50", text)
            self.assertIn("Credit grants", text)

    async def test_cost_estimate_fallback_renewal_and_codex_outage(self):
        now = int(datetime(2030, 4, 3, 12).timestamp())
        credits.configure(self.manager, now, 10, "2030-04-05", False)
        reporting(self.manager, now)
        with (
            patch("nightwire.usage.account", return_value=None),
            patch(
                "nightwire.credits.spend",
                side_effect=[Decimal("3.257"), Decimal("50"), TimeoutError],
            ) as costs,
        ):
            await tick(self.client, now + 3600)
            text = self.channel.send.await_args.args[0]
            self.assertIn("estimated **$6.74", text)
            self.assertIn("unavailable", text)
            await tick(self.client, now + 7200)
            self.assertIn("$0.00", self.channel.send.await_args.args[0])
            text = await credits.line(self.manager, now + 8000)
            self.assertIn("costs unavailable", text)
            self.assertIn("$10.00", text)
            text = await credits.line(self.manager, now + 172800)
            self.assertIn("due today", text)
            self.assertNotIn("$10.00", text)
            self.assertEqual(costs.await_count, 3)

    async def test_api_grant_validation_and_ownership(self):
        renewal = (datetime.now() + timedelta(days=2)).date().isoformat()
        for amount, day in [
            (-1, renewal),
            (0.001, renewal),
            (10, "yesterday"),
            (10, None),
            (None, renewal),
        ]:
            with self.assertRaises(UserError):
                await self.command("usage", api_balance=amount, renews=day)
        self.i.user.id = 9
        await self.command("usage", api_balance=12, renews=renewal)
        self.assertIsNone(credits.grant(self.manager))

    def test_costs_reject_partial_or_unrelated_results(self):
        result = dict(amount=dict(value=0.25, currency="usd"))
        bucket = dict(start_time=100, end_time=200, results=[result, result])
        payload = dict(has_more=False, data=[bucket])
        self.assertEqual(credits._amount(payload, 100, 200), Decimal("0.50"))
        for bad in [dict(payload, has_more=True), dict(payload, data=[dict(bucket, start_time=0)])]:
            with self.assertRaises(ValueError):
                credits._amount(bad, 100, 200)
        result["amount"]["currency"] = "eur"
        with self.assertRaises(ValueError):
            credits._amount(payload, 100, 200)

    async def test_cost_access_requires_private_file_and_no_redirects(self):
        path = self.home / "openai_costs_key"
        path.write_text("offline")
        if os.name == "nt":
            import win32security as security

            acl = security.GetNamedSecurityInfo(
                str(path), security.SE_FILE_OBJECT, security.DACL_SECURITY_INFORMATION
            ).GetSecurityDescriptorDacl()
            acl.AddAccessAllowedAce(
                security.ACL_REVISION, 1, security.ConvertStringSidToSid("S-1-1-0")
            )
            security.SetNamedSecurityInfo(
                str(path), security.SE_FILE_OBJECT, security.DACL_SECURITY_INFORMATION,
                None, None, acl, None
            )
        else:
            path.chmod(0o644)
        with patch("nightwire.credits.aiohttp.ClientSession") as session:
            with self.assertRaises(ValueError):
                await credits.spend(path, 100, 200)
            session.assert_not_called()
        path.unlink()
        from nightwire.private import create

        with create(path) as stream:
            stream.write("offline")
        with patch("nightwire.credits.aiohttp.ClientSession") as client:
            get = client.return_value.__aenter__.return_value.get = Mock(return_value=AsyncMock())
            response = get.return_value.__aenter__.return_value
            response.status = 200
            response.json = AsyncMock(return_value={"has_more": False, "data": []})
            self.assertEqual(await credits.spend(path, 100, 200), 0)
            self.assertEqual(get.call_args.args[0], "https://api.openai.com/v1/organization/costs")
            self.assertFalse(get.call_args.kwargs["allow_redirects"])

    async def test_stranger_cannot_request_limits(self):
        self.i.user.id = 9
        with patch("nightwire.usage.account") as account:
            await self.command("usage", hourly=True)
            account.assert_not_awaited()
        self.assertFalse(self.manager.db.execute("SELECT 1 FROM usage_reports").fetchone())
