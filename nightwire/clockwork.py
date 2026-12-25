"""Finite schedules and a daily activity summary."""

import asyncio
import logging
from time import time

import aiohttp
import discord

from . import credits, health_chart, usage, telemetry
from .controls import Card
from .manager import UserError
from .state import notify_setting

log = logging.getLogger(__name__)

# Allow a little slack before Discord's one-day inactivity cutoff.
KEEPALIVE_INTERVAL = 86400 - 600
KEEPALIVE_MESSAGE = "🌙 Keeping this thread visible · Disable with `/keepalive enabled:False`"


async def tick(client, now=None):
    from .discord_bot import private_parent, valid_thread

    now = int(time()) if now is None else now
    manager = client.manager
    config = client.config
    parent = client.get_channel(config.channel_id)
    if not private_parent(parent, config):
        return
    owner = str(config.owner_id)
    day = now // 86400
    digest = manager.db.execute("SELECT * FROM digest WHERE owner=?", (owner,)).fetchone()
    if digest and digest["last_day"] < day and now % 86400 >= digest["hour"] * 3600:
        try:
            await parent.send(manager.summary(now), allowed_mentions=discord.AllowedMentions.none())
        except discord.HTTPException as exc:
            log.warning("Cannot send daily digest (%s)", type(exc).__name__)
        else:
            manager.db.execute("UPDATE digest SET last_day=? WHERE owner=?", (day, owner))
    for job in manager.due(now):
        tid = int(job["tid"])
        try:
            thread = client.get_channel(tid) or await client.fetch_channel(tid)
            if not valid_thread(thread, config) or thread.locked or tid in manager.tasks:
                continue
            if not manager.claim(job, now):
                continue
            card = Card(thread, config, manager, notify=notify_setting(manager.prefs(tid)))
            await manager.reply(tid, job["prompt"], card)
        except (discord.HTTPException, UserError) as exc:
            log.warning("Scheduled thread unavailable (%s)", type(exc).__name__)

    if not manager.draining and not manager.closed:
        await hourly_report(client, now)
        await keep_threads_visible(client, now)


async def keep_threads_visible(client, now):
    from .discord_bot import valid_thread

    m = client.manager
    if m.closed or m.draining:
        return
    rows = m.db.execute(
        """SELECT t.id FROM threads t LEFT JOIN thread_keepalive k ON k.tid=t.id
           WHERE t.owner=? AND COALESCE(k.enabled,1)=1 AND COALESCE(k.next_due,0)<=?""",
        (str(client.config.owner_id), now),
    ).fetchall()
    for row in rows:
        if m.closed or m.draining:
            return
        tid = int(row["id"])
        if (
            tid in m.terminating
            or discord.utils.snowflake_time(tid).timestamp() > now - KEEPALIVE_INTERVAL
        ):
            continue
        try:
            # Reserve the check across concurrent ticks. Retry unavailable threads later.
            m._owned(tid)
            if not m.db.execute(
                """INSERT INTO thread_keepalive(tid,next_due) VALUES (?,?)
                   ON CONFLICT(tid) DO UPDATE SET next_due=excluded.next_due
                   WHERE enabled=1 AND next_due<=?""",
                (str(tid), now + 600, now),
            ).rowcount:
                continue
            async with asyncio.timeout(15):
                thread = client.get_channel(tid) or await client.fetch_channel(tid)
                if (
                    m.closed
                    or m.draining
                    or not valid_thread(thread, client.config)
                    or thread.id != tid
                    or thread.locked
                    or not m.keepalive(tid)
                ):
                    continue
                latest = discord.utils.snowflake_time(thread.last_message_id or tid).timestamp()
                due = int(latest) + KEEPALIVE_INTERVAL
                if due <= now:
                    await thread.send(
                        KEEPALIVE_MESSAGE,
                        silent=True,
                        allowed_mentions=discord.AllowedMentions.none(),
                    )
                    due = now + KEEPALIVE_INTERVAL
                if not m.closed:
                    m.db.execute(
                        "UPDATE thread_keepalive SET next_due=? WHERE tid=?", (due, str(tid))
                    )
        except (discord.HTTPException, aiohttp.ClientError, OSError, UserError) as exc:
            log.warning("Thread keepalive deferred (%s)", type(exc).__name__)


def reporting(manager, now, enabled=None):
    cfg = manager.config
    key = (str(cfg.owner_id), str(cfg.guild_id), str(cfg.channel_id))
    due = (now // 3600 + 1) * 3600
    if enabled is not None:
        manager.db.execute(
            """INSERT INTO usage_reports(owner,guild,channel,enabled,next_due)
            VALUES (?,?,?,?,?) ON CONFLICT(owner,guild,channel) DO UPDATE SET
            enabled=excluded.enabled,next_due=excluded.next_due,unavailable=0""",
            (*key, enabled, due),
        )
    elif cfg.codex_hourly:
        manager.db.execute(
            """INSERT OR IGNORE INTO usage_reports(owner,guild,channel,next_due)
            VALUES (?,?,?,?)""",
            (*key, due),
        )
    row = manager.db.execute(
        "SELECT * FROM usage_reports WHERE owner=? AND guild=? AND channel=?", key
    ).fetchone()
    if row and (cfg.codex_hourly if row["enabled"] is None else row["enabled"]):
        return row


async def hourly_report(client, now):
    from .discord_bot import private_parent

    m = client.manager
    cfg = client.config
    row = reporting(m, now)
    if not row or row["next_due"] > now:
        return
    before = credits.grant(m)
    message, available = await usage.report(m, now)
    chart = await health_chart.chart(m) if not m.closed else None
    # A lookup can outlive a permission change, /usage hourly:False or shutdown.
    channel = client.get_channel(cfg.channel_id)
    if m.closed or m.draining or not private_parent(channel, cfg):
        return
    current = reporting(m, now)
    if not current or current["next_due"] != row["next_due"] or before != credits.grant(m):
        return
    key = (row["owner"], row["guild"], row["channel"])
    due = (now // 3600 + 1) * 3600
    # Reserve this hour before sending, avoiding duplicate notices on reconnect.
    if not m.db.execute(
        """UPDATE usage_reports SET next_due=? WHERE owner=? AND guild=?
        AND channel=? AND next_due=?""",
        (due, *key, row["next_due"]),
    ).rowcount:
        return
    health = telemetry.summary(client)
    if not available and row["unavailable"] and before is None:
        message = health
    else:
        message = message[:1150] + "\n\n" + health
    options = dict(allowed_mentions=discord.AllowedMentions.none(), suppress_embeds=True)
    try:
        if chart and channel.permissions_for(channel.guild.me).attach_files:
            try:
                await channel.send(message, file=chart, **options)
            except discord.HTTPException as exc:
                if exc.status not in (400, 403, 413) or not private_parent(channel, cfg):
                    raise
                await channel.send(message, **options)
        else:
            await channel.send(message, **options)
    except discord.HTTPException as exc:
        log.warning("Cannot send hourly Codex usage (%s)", type(exc).__name__)
        return
    if not m.closed:
        m.db.execute(
            """UPDATE usage_reports SET unavailable=? WHERE owner=? AND guild=?
            AND channel=? AND next_due=?""",
            (not available, *key, due),
        )
