"""On-demand rich delivery. REST only. Never start a second gateway."""
import asyncio
from datetime import datetime
import json
import secrets
import sqlite3
import sys
from pathlib import Path

import discord

from . import config, exports
from .controls import Card
from .discord_bot import valid_thread
from .previews import Previews


class Delivery:
    def __init__(self, db, settings):
        self.config = settings
        self.db = db
        db.row_factory = sqlite3.Row
        self.previews = Previews(self._thread)

    def _thread(self, tid):
        row = self.db.execute(
            "SELECT * FROM threads WHERE id=? AND owner=?", (str(tid), str(self.config.owner_id))
        ).fetchone()
        if not row:
            raise ValueError("Unknown thread")
        return row

    def register(self, view):
        self.db.execute("""CREATE TABLE IF NOT EXISTS native_buttons(
            id TEXT PRIMARY KEY, tid TEXT, action TEXT, root TEXT, path TEXT,
            version TEXT, expires INTEGER)""")
        self.db.execute("DELETE FROM native_buttons WHERE expires <= unixepoch()")
        for button in view.children:
            action = next(name for name in ("attach", "original", "explore", "reveal")
                          if getattr(view, name, None) is button)
            button.custom_id = "nwfile:" + secrets.token_urlsafe(24)
            self.db.execute(
                "INSERT INTO native_buttons VALUES (?,?,?,?,?,?,unixepoch()+3600)",
                (button.custom_id, str(view.tid), action, str(view.root), str(view.path),
                 json.dumps(getattr(view, "version", None), default=datetime.isoformat)),
            )

    async def click(self, thread, key):
        row = self.db.execute(
            "SELECT * FROM native_buttons WHERE id=? AND tid=? AND expires>unixepoch()",
            (key, str(thread.id)),
        ).fetchone()
        if not row or Path(self._thread(thread.id)["cwd"]) != Path(row["root"]):
            raise ValueError("Expired")
        root, path = Path(row["root"]), Path(row["path"])
        action = row["action"]
        if action == "explore":
            exports.open_folder(path)
        elif action == "reveal":
            exports.reveal_file(root, path)
        elif action in {"original", "attach"}:
            limit = thread.guild.filesize_limit if action == "attach" else None
            expected = json.loads(row["version"])
            if isinstance(expected[2], str):
                expected[2] = datetime.fromisoformat(expected[2])
            _, data = exports.snapshot(root, path, limit, expected=tuple(expected))
            if action == "original":
                exports.open_original(path)
            else:
                await exports.upload(thread, [(path, data)])
                self.db.execute("DELETE FROM native_buttons WHERE id=?", (key,))
                return "File attached in this thread."
        else:
            raise ValueError("Invalid action")
        return "Sent to the desktop running Nightwire."


class Thread(discord.Thread):
    async def send(self, *args, **kwargs):
        if view := kwargs.get("view"):
            self.delivery.register(view)
        result = await super().send(*args, **kwargs)
        if not self.posted:
            print("posted", flush=True)
            self.posted = True
        return result


async def connect(client, settings, tid):
    guild = await client.fetch_guild(settings.guild_id)
    parent, member, data = await asyncio.gather(
        guild.fetch_channel(settings.channel_id),
        guild.fetch_member(client.user.id),
        client.http.get_channel(tid),
    )
    if int(data["guild_id"]) != guild.id or data["type"] not in (10, 11, 12):
        raise ValueError("Invalid channel")
    guild._add_channel(parent)
    guild._add_member(member)
    thread = Thread(guild=guild, state=client._connection, data=data)
    if not valid_thread(thread, settings) or thread.id != tid:
        raise ValueError("Thread unavailable")
    return thread


async def main():
    request = json.load(sys.stdin)
    profile = Path(request["profile"])
    settings = config.load(profile / "config.toml")
    tid = int(request["tid"])
    db = sqlite3.connect(profile / "sessions.sqlite", isolation_level=None)
    delivery = Delivery(db, settings)
    try:
        row = delivery._thread(tid)
        async with discord.Client(intents=discord.Intents.none()) as client:
            await client.login((profile / "token").read_text().strip())
            thread = await connect(client, settings, tid)
            thread.delivery = delivery
            thread.posted = False
            if key := request.get("key"):
                print("ok " + await delivery.click(thread, key), flush=True)
                return
            if request.get("replay"):
                from .presentation import last_answer
                previous = await last_answer(thread, client.user.id, settings.owner_id)
                if not previous:
                    raise ValueError("No recorded answer")
                request["text"] = previous[1]
            card = Card(thread, settings, delivery)
            card.identity(row["agent"], "solo", row["cwd"])
            started = db.execute("SELECT updated FROM activity WHERE tid=?", (str(tid),)).fetchone()
            card.replaying = bool(request.get("replay")) or not started
            if started:
                card.started_ns = int(started[0]) * 10**9
            await card.answer(request["text"], heading=card.answer_heading,
                              ping_owner=request["ping"])
            print("ok", flush=True)
        if delivery.previews.runner:
            await asyncio.sleep(3600)
    finally:
        await delivery.previews.close()
        db.close()


if __name__ == "__main__":
    asyncio.run(main())
