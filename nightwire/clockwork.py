"""Finite schedules and a daily activity summary."""

import logging
from time import time

import discord

from .controls import Card
from .manager import UserError

log = logging.getLogger(__name__)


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
            card = Card(thread, config, manager, notify=manager.prefs(tid)["notify"])
            await manager.reply(tid, job["prompt"], card)
        except (discord.HTTPException, UserError) as exc:
            log.warning("Scheduled thread %s unavailable (%s)", tid, type(exc).__name__)
