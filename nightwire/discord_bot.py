"""Discord commands. Every entry point checks both identity and channel."""

import asyncio
import io
import logging
from functools import partial
from pathlib import Path
from time import time
from typing import Literal

import discord
from discord import app_commands

from . import credits, gpu, history, icons, session_browser, usage
from .changes import changes
from .clockwork import reporting, tick
from .config import GENERAL, GENERAL_WRITE, Config
from .controls import Card
from .help import GUIDES, guide, matches
from .maintenance import Maintenance
from .manager import SHARED_PERMISSIONS, Manager, UserError
from .media import Screenshot
from .presentation import AttachmentError, last_answer, with_attachments
from .presentation import chunks as chunks
from .recovery import Inbox
from .state import notify_setting

log = logging.getLogger(__name__)
Agent = Literal["claude", "codex", "koji"]


def private_parent(channel, config: Config) -> bool:
    return (
        isinstance(channel, discord.TextChannel)
        and channel.guild.id == config.guild_id
        and channel.id == config.channel_id
        and not channel.permissions_for(channel.guild.default_role).view_channel
    )


def valid_thread(channel, config: Config) -> bool:
    return isinstance(channel, discord.Thread) and private_parent(channel.parent, config)


class NightwireClient(discord.Client):
    def __init__(self, config: Config, manager: Manager):
        intents = discord.Intents.none()
        intents.guilds = intents.guild_messages = intents.message_content = True
        super().__init__(intents=intents, allowed_mentions=discord.AllowedMentions.none())
        self.manager = manager
        self.config = config
        self.guild_scope = discord.Object(id=config.guild_id)
        self.tree = app_commands.CommandTree(self)
        self.clock = None
        self.sweeper = None
        self.maintenance = Maintenance(self)
        self.inbox = Inbox(self)
        self.missed_commands = 0
        self.disconnects = 0
        self.reconnecting = False
        self.catchup = None
        self.watchdog = None
        self.power_task = None

    async def setup_hook(self):
        self.maintenance.startup_phase("command sync")
        await self.tree.sync(guild=self.guild_scope)
        self.maintenance.startup_phase("gateway")
        self.clock = asyncio.create_task(self.poll())
        self.sweeper = asyncio.create_task(self.watch_threads())
        self.catchup = asyncio.create_task(self.inbox.watch())
        self.watchdog = asyncio.create_task(self.inbox.watchdog())
        self.power_task = asyncio.create_task(self.manager.power.watch())

    async def on_raw_thread_delete(self, payload: discord.RawThreadDeleteEvent):
        if payload.guild_id == self.config.guild_id and payload.parent_id == self.config.channel_id:
            await self.manager.terminate(payload.thread_id)

    async def reconcile_threads(self):
        # Archived threads can be absent from cache. Only Unknown Channel confirms removal.
        if not private_parent(self.get_channel(self.config.channel_id), self.config):
            return
        for tid in self.manager.thread_ids():
            if self.get_channel(tid) is not None:
                continue
            try:
                await self.fetch_channel(tid)
            except discord.NotFound as exc:
                if exc.code == 10003:
                    await self.manager.terminate(tid)
            except discord.HTTPException as exc:
                log.warning("Could not verify thread (HTTP %s)", exc.status)

    async def watch_threads(self):
        while True:
            await self.wait_until_ready()
            await self.maintenance.booted.wait()
            try:
                await self.reconcile_threads()
            except Exception as exc:
                log.error("Thread check failed (%s)", type(exc).__name__)
            await asyncio.sleep(300)

    async def refresh_projects(self):
        if discovery := getattr(self.config, "discovery", None):
            await discovery.refresh(self.config.projects)

    async def poll(self):
        while True:
            await self.wait_until_ready()
            await self.maintenance.booted.wait()
            try:
                await self.refresh_projects()
                if not self.manager.draining:
                    await tick(self)
                    await self.maintenance.report()
            except Exception as exc:
                log.error("Schedule check failed (%s)", type(exc).__name__)
            await asyncio.sleep(30)

    async def on_disconnect(self):
        self.disconnects += 1
        self.reconnecting = True
        # discord.py may retry gateway establishment until the startup watchdog fires.
        if self.maintenance.control and not self.maintenance.booted.is_set():
            (self.maintenance.control / "disconnected").touch()

    async def on_resumed(self):
        self.reconnecting = False
        self.inbox.wake.set()

    async def on_ready(self):
        self.reconnecting = False
        self.inbox.wake.set()
        try:
            await self.maintenance.ready()
        except Exception as exc:
            if self.maintenance.booted.is_set():
                log.warning("Could not deliver recovery notice (%s)", type(exc).__name__)
                return
            log.error(
                "Startup checks failed at %s (%s)", self.maintenance.phase, type(exc).__name__
            )
            self.maintenance.startup_phase(self.maintenance.phase, "check failed")
            self.maintenance.exit_code = 1
            await self.close()
            return
        log.info("Connected to Discord · %s", self.maintenance.release)

    async def close(self):
        workers = [
            task
            for task in (
                self.clock,
                self.sweeper,
                self.catchup,
                self.watchdog,
                self.power_task,
                self.maintenance.task,
            )
            if task
            and task is not asyncio.current_task()
            and not task.done()
            and not (task is self.maintenance.task and self.maintenance.committed)
        ]
        for task in workers:
            task.cancel()
        await asyncio.gather(*workers, return_exceptions=True)
        try:
            await self.manager.close()
        finally:
            await super().close()

    def card(self, thread):
        prefs = self.manager.prefs(thread.id)
        return Card(thread, self.config, self.manager, notify=notify_setting(prefs))

    async def on_message(self, message: discord.Message):
        if not self.inbox.eligible(message):
            return
        if self.reconnecting:
            # Discord can replay gateway events before RESUMED. Read them in
            # history order instead of steering an old message into a new turn.
            self.inbox.wake.set()
            return
        if self.maintenance.control and not self.maintenance.booted.is_set():
            await self.maintenance.booted.wait()
        send = Card(message.channel, self.config, self.manager)
        try:
            await self.inbox.accept(message)
        except UserError as exc:
            if getattr(message, "id", None) and self.manager.cursor(message.channel.id) is not None:
                self.manager.receipt(message.channel.id, message.id)
            await send(str(exc))
        except Exception as exc:
            log.error("Reply deferred (%s)", type(exc).__name__)
            self.inbox.wake.set()

    async def on_error(self, event_method, *args, **kwargs):
        log.error("Discord event failed (%s)", event_method)


def create_client(config: Config, manager: Manager) -> discord.Client:
    client = NightwireClient(config, manager)
    tree = client.tree
    scope = client.guild_scope

    def owner(i):
        return i.guild_id == config.guild_id and i.user.id == config.owner_id and not i.user.bot

    async def begin(i, where="thread"):
        allowed = (
            where != "parent"
            and valid_thread(i.channel, config)
            or where != "thread"
            and private_parent(i.channel, config)
        )
        if not owner(i) or not allowed:
            await i.response.send_message(
                "Owner only. Use the private channel for new tasks and a task thread for controls.",
                ephemeral=True,
            )
            return False
        if client.maintenance.control and not client.maintenance.booted.is_set():
            await i.response.send_message(
                "Startup checks in progress. Retry shortly.", ephemeral=True
            )
            return False
        try:
            await i.response.defer(ephemeral=True, thinking=True)
        except discord.NotFound as exc:
            if exc.code != 10062:
                raise
            client.missed_commands += 1
            log.warning(
                "Discord interaction expired before launch. No action taken. Resubmit the command."
            )
            return False
        return True

    async def launch(
        i,
        agent,
        project,
        prompt,
        topic,
        strategy="solo",
        session=None,
        notify=None,
        write=None,
        name=None,
    ):
        if not await begin(i, "parent"):
            return
        if getattr(manager, "draining", False):
            raise UserError("Maintenance pending. Wait for the online notice.")
        if session is None and write and project is not None:
            raise UserError(
                "The write option is for general chats only. Named projects use their configured permissions."
            )
        if project is not None or session is not None:
            await client.refresh_projects()
        if session is not None:
            try:
                saved = await history.locate(session, agent)
            except ValueError as exc:
                raise UserError(str(exc)) from None
            agent, session = saved.agent, saved.id
            if project is not None and config.projects.get(project) != saved.cwd:
                raise UserError(
                    "That project doesn't match this session. Leave project blank to auto-detect it."
                )
            linked = manager.linked_thread(session)
            if linked:
                message = f"Already connected. Continue in <#{linked}>."
                if write is not None:
                    channel = client.get_channel(linked) or await client.fetch_channel(linked)
                    if not valid_thread(channel, config) or channel.id != linked:
                        raise UserError("Cannot verify the original private thread.")
                    row = manager._owned(linked)
                    if (
                        row["session"] != session
                        or row["cwd"] != str(saved.cwd)
                        or (project is not None and row["project"] != project)
                    ):
                        raise UserError(
                            f"Use /permissions inside <#{linked}> to change its access."
                        )
                    result = manager.permissions(linked, "write" if write else "read")
                    message = f"<#{linked}> · {result}"
                if linked not in manager.tasks and history.codex_busy(agent, session):
                    message += f" {history.CODEX_BUSY} Then reply in <#{linked}>."
                await i.edit_original_response(content=message)
                return
            if history.codex_busy(agent, session):
                raise UserError(f"{history.CODEX_BUSY} Then retry /resume.")
            if project is None:
                names = [name for name, path in config.projects.items() if path == saved.cwd]
                if len(names) > 1:
                    raise UserError(
                        "Multiple aliases match. Choose a project to select its permissions."
                    )
                project = names[0] if names else "saved session"
            if project == "saved session" and not manager.safe_directory(saved.cwd):
                raise UserError("This directory contains or belongs to Nightwire's private state.")
            if write or (
                write is None
                and agent in SHARED_PERMISSIONS
                and project == "saved session"
                and saved.cwd == Path.home().resolve() / "Projects"
                and manager.codex_default() in ("ask", "write")
                and GENERAL_WRITE in config.writable
            ):
                project = manager.write_project(project, saved.cwd)
            if manager.bound(session):
                raise UserError("Session already in use.")
        elif project is None and strategy == "solo" and prompt.strip():
            general_edits = (
                write
                if write is not None
                else (
                    agent in SHARED_PERMISSIONS
                    and manager.codex_default() in ("ask", "write")
                    and GENERAL_WRITE in config.writable
                )
            )
            project = GENERAL_WRITE if general_edits else GENERAL
            manager.general_directory(project)
        elif project not in config.projects or not prompt.strip():
            raise UserError("Choose a configured project and enter a message.")
        title = f"{agent.title()} · {project}"
        if project in (GENERAL, GENERAL_WRITE):
            title += " · ~/Projects" + (
                " · writes across repositories" if project == GENERAL_WRITE else " · read-only"
            )
        if strategy != "solo":
            title = f"{strategy.title()} · {title}"
        if name is None:
            suffix = " ".join(topic.split()) or i.created_at.strftime("%b %d %H:%M UTC")
            name = f"{title} · {suffix}".encode("utf-16-le")[:200].decode("utf-16-le", "ignore")
        else:
            name = name.strip()
            if not name or len(name.encode("utf-16-le")) > 200 or len(name.splitlines()) != 1:
                raise UserError(
                    "Choose a single-line thread name of 1–100 characters. Some emoji count twice."
                )
        thread = await i.channel.create_thread(name=name, type=discord.ChannelType.public_thread)
        await thread.add_user(i.user)
        send = Card(thread, config, manager, notify=notify)
        access = {} if write is None else {"mode": "write" if write else "read"}
        if agent == "koji":
            await send(
                "**Koji** uses OpenAI API credits. Codex permissions apply to Koji and its workers. Delegation can incur additional charges."
            )
        if session:
            manager.bind(thread.id, agent, project, session=session, saved=saved, **access)
            mode = manager.access_label(manager._thread(thread.id))
            await send(
                f"**{title}** · Saved session connected ({mode}). Reply to continue. Change access with /permissions or release with /handback."
            )
        else:
            await send(
                f"**{title}** · Reply to continue. /tune for settings. /help for controls.\n\n{prompt}"
            )
            if strategy == "solo":
                await manager.start(thread.id, agent, project, prompt, send, **access)
            else:
                await manager.start(thread.id, agent, project, prompt, send, strategy=strategy)
        if notify is not None:
            manager.db.execute(
                "UPDATE prefs SET notify=? WHERE tid=?", (1 if notify else None, str(thread.id))
            )
        await i.edit_original_response(content=f"Follow progress and reply in {thread.mention}.")

    @tree.command(guild=scope, description="Start a conversation in a new thread.")
    @app_commands.describe(
        project="Leave blank for a chat in ~/Projects.",
        agent="Defaults to Codex. Koji uses paid API credits.",
        write="True permits automatic edits across ~/Projects if granted. False forces read-only.",
    )
    @app_commands.describe(name="Exact name for a new thread. Overrides the generated title.")
    @app_commands.describe(
        notify="Defaults to final answers. True adds failures and decisions. False mutes mentions."
    )
    async def ask(
        interaction: discord.Interaction,
        prompt: str,
        agent: Agent = "codex",
        project: str | None = None,
        topic: str = "",
        notify: bool | None = None,
        write: bool | None = None,
        name: app_commands.Range[str, 1, 100] | None = None,
    ):
        await launch(
            interaction, agent, project, prompt, topic, notify=notify, write=write, name=name
        )

    @tree.command(
        guild=scope, description="Compare independent answers or have one agent review the other."
    )
    @app_commands.describe(name="Exact name for a new thread. Overrides the generated title.")
    @app_commands.describe(
        notify="Defaults to final answers. True adds failures and decisions. False mutes mentions."
    )
    async def swarm(
        interaction: discord.Interaction,
        lead: Agent,
        project: str,
        strategy: Literal["compare", "review"],
        prompt: str,
        topic: str = "",
        notify: bool | None = None,
        name: app_commands.Range[str, 1, 100] | None = None,
    ):
        await launch(interaction, lead, project, prompt, topic, strategy, notify=notify, name=name)

    @tree.command(
        guild=scope, description="Connect a saved session. Close the terminal agent first."
    )
    @app_commands.describe(
        session="Paste a local UUID or 32-character Koji ID, or choose from recent sessions",
        agent="Optional provider filter",
        project="Optional project filter",
        write="True permits automatic edits if granted. False forces read-only. Omit to keep defaults.",
    )
    @app_commands.describe(name="Exact name for a new thread. Overrides the generated title.")
    async def resume(
        interaction: discord.Interaction,
        session: str,
        agent: Agent | None = None,
        project: str | None = None,
        write: bool | None = None,
        name: app_commands.Range[str, 1, 100] | None = None,
    ):
        await launch(
            interaction, agent, project, "", "Resumed", session=session, write=write, name=name
        )

    @tree.command(
        guild=scope,
        description="Check or change edits in this thread while keeping the session and history.",
    )
    @app_commands.describe(
        mode="Codex and Koji write automatically, ask prompts each turn, read disables edits. Omit to check.",
        scope="Codex and Koji share defaults for new chats and idle writable threads without overrides.",
        network="With codex-default, allow internet access for writable Codex and Koji turns.",
        windows="Grant Windows access. With network on, writable Codex defaults to full Linux and Windows access.",
        full_host="Codex only. Allow unrestricted Linux and Windows access when Windows and network are on.",
    )
    async def permissions(
        interaction: discord.Interaction,
        mode: Literal["read", "ask", "write"] | None = None,
        scope: Literal["thread", "codex-default"] = "thread",
        network: bool | None = None,
        windows: bool | None = None,
        full_host: bool | None = None,
    ):
        default = scope == "codex-default"
        if await begin(interaction, "either" if default else "thread"):
            if network is not None and not default:
                raise UserError(
                    "Use scope:codex-default to set network access for all writable Codex and Koji threads."
                )
            if full_host is not None:
                if any(value is not None for value in (mode, windows, network)):
                    raise UserError("Change full_host separately from other permissions.")
                manager.set_full_host(None if default else interaction.channel.id, full_host)
            if windows is not None:
                if network is not None or mode is not None:
                    raise UserError(
                        "Change Windows access separately so the host grant can be verified before saving."
                    )
                await manager.set_windows(None if default else interaction.channel.id, windows)
            if mode in ("ask", "write"):
                await client.refresh_projects()
            if default:
                online = manager.codex_network(network)
                if mode is None:
                    result = (
                        f"Codex and Koji default · {manager.codex_default() or 'host settings'}"
                    )
                else:
                    result = manager.set_codex_default(mode)
                result += f"\nNetwork for all writable Codex and Koji threads · **{'on' if online else 'off'}**. Active turns keep their current setting."
                result += f"\nWindows PowerShell default · **{'on' if manager.codex_windows() else 'off'}** for writable Codex and Koji threads."
                result += f"\nCodex full host default · **{'on' if manager.full_host_default() else 'off'}**. Requires write, Windows and network. Grants unrestricted Linux and Windows user access."
            else:
                result = manager.permissions(interaction.channel.id, mode)
            if full_host is not None:
                result += f"\nFull host preference saved · **{'on' if full_host else 'off'}** for future eligible turns. Active turns keep their current access."
            if windows is not None:
                result += "\n" + (
                    "Windows PowerShell verified. Runs as your Windows account with host file and network access."
                    if windows
                    else "Windows PowerShell disabled."
                )
                result += " Applies from the next turn. Use /stop to end an active turn."
            await interaction.edit_original_response(content=result)

    @resume.autocomplete("session")
    async def session_choices(i: discord.Interaction, current: str):
        if not owner(i) or not private_parent(i.channel, config):
            return []
        await client.refresh_projects()
        agent, project = i.namespace.agent or "codex", i.namespace.project
        if agent not in icons.AGENTS:
            return []
        aliases = {
            path: name for name, path in config.projects.items() if not project or name == project
        }
        rows = await history.recent(agent, set(aliases), current)
        return [
            app_commands.Choice(name=f"{aliases[r.cwd]} · {r.label}", value=r.id)
            for r in rows
            if not manager.bound(r.id)
        ]

    @tree.command(guild=scope, description="Browse and resume your saved sessions privately.")
    @app_commands.describe(
        agent="Defaults to Codex",
        project="Limit to one project",
        query="Search by saved title, project or part of a session ID",
    )
    @app_commands.describe(name="Exact name for a new thread. Overrides the generated title.")
    async def sessions(
        interaction: discord.Interaction,
        agent: Agent = "codex",
        project: str | None = None,
        query: str = "",
        name: app_commands.Range[str, 1, 100] | None = None,
    ):
        if not await begin(interaction, "parent"):
            return
        await client.refresh_projects()
        rows = await session_browser.entries(manager, agent, project, query)
        if not rows:
            await interaction.edit_original_response(
                content=f"No matching local {agent.title()} sessions. Try another filter or /resume with a full ID."
            )
            return
        view = session_browser.SessionBrowser(
            manager,
            agent,
            rows,
            partial(launch, name=name),
            lambda i: owner(i) and private_parent(i.channel, config),
        )
        await interaction.edit_original_response(
            content=view.content, view=view, allowed_mentions=discord.AllowedMentions.none()
        )

    @sessions.autocomplete("project")
    @ask.autocomplete("project")
    @resume.autocomplete("project")
    @swarm.autocomplete("project")
    async def project_names(i: discord.Interaction, current: str):
        if not owner(i) or not private_parent(i.channel, config):
            return []
        await client.refresh_projects()
        return [
            app_commands.Choice(name=name, value=name)
            for name in config.projects
            if current.casefold() in name.casefold()
        ][:25]

    @tree.command(
        guild=scope, description="Release a saved session and get the local resume command."
    )
    async def handback(interaction: discord.Interaction):
        if await begin(interaction):
            tid = interaction.channel.id
            row = manager.idle(tid)
            peer = "claude" if row["agent"] == "codex" else "codex"
            sessions = [(row["agent"], row["session"]), (peer, manager.peer_session(tid))]
            if not any(session for _, session in sessions):
                raise UserError("No completed session to release yet.")
            command = "` or `".join(history.handback(name, sid) for name, sid in sessions if sid)
            if row["project"] == "saved session":
                await manager.terminate(tid)
                folder = "original"
            else:
                await manager.reset(tid)
                folder = row["project"]
            await interaction.edit_original_response(
                content=(
                    f"Released. From the **{folder}** folder run `{command}`. Schedule cleared."
                )
            )

    @tree.command(guild=scope, description="Change lead agent in this thread with a handoff brief.")
    async def switch(interaction: discord.Interaction, agent: Agent, brief: str):
        if await begin(interaction):
            tid = interaction.channel.id
            row = manager.idle(tid)
            if row["project"] == "saved session":
                raise UserError("Use /ask in a registered project to switch agents.")
            if agent == row["agent"] or not brief.strip():
                raise UserError("Choose a different lead and provide a handoff brief.")
            await manager.reset(tid)
            manager.db.execute("UPDATE threads SET agent=? WHERE id=?", (agent, str(tid)))
            manager.tune(tid, model="default", effort="default")
            card = client.card(interaction.channel)
            await card(f"**New lead · {agent.title()}**\n{brief}")
            await manager.reply(tid, brief, card)
            await interaction.edit_original_response(
                content="Started a new session with your brief. Schedule cleared."
            )

    @tree.command(
        guild=scope,
        description="Change model, effort, persona or notification settings for this thread.",
    )
    @app_commands.describe(
        notify="True mentions you on completion, failure and decisions. False mutes mentions."
    )
    async def tune(
        interaction: discord.Interaction,
        model: str | None = None,
        effort: Literal[
            "default", "none", "minimal", "low", "medium", "high", "xhigh", "max", "ultracode"
        ]
        | None = None,
        persona: Literal["default", "architect", "reviewer", "tester", "debugger", "performance"]
        | None = None,
        notify: bool | None = None,
    ):
        if await begin(interaction):
            result = manager.tune(
                interaction.channel.id, model=model, effort=effort, persona=persona, notify=notify
            )
            await interaction.edit_original_response(content=result)

    @tree.command(
        guild=scope,
        description="Check or toggle silent daily reminders to keep this thread visible.",
    )
    async def keepalive(interaction: discord.Interaction, enabled: bool | None = None):
        if await begin(interaction):
            active = manager.keepalive(interaction.channel.id, enabled)
            await interaction.edit_original_response(
                content=(
                    "Keepalive **on** · After 23h 50m of silence, Nightwire posts a quiet reminder. No agent runs."
                    if active
                    else "Keepalive **off** · This thread can archive normally."
                )
            )

    @tree.command(
        guild=scope, description="See active and recent tasks or only those needing attention."
    )
    async def board(
        interaction: discord.Interaction,
        inbox: bool = False,
        page: app_commands.Range[int, 1, None] = 1,
    ):
        if await begin(interaction, "either"):
            rows = manager.board(inbox=inbox)
            pages = max(1, (len(rows) + 9) // 10)
            head = "Needs attention" if inbox else "Nightwire"
            result = "\n".join(rows[(page - 1) * 10 : page * 10]) or "No tasks on this page."
            await interaction.edit_original_response(
                content=f"**{head} · {page}/{pages}**\n{result}"
            )

    @tree.command(
        guild=scope,
        description="Show the last 24 hours. Optionally set a daily UTC posting hour or -1 to disable.",
    )
    async def digest(
        interaction: discord.Interaction, hour: app_commands.Range[int, -1, 23] | None = None
    ):
        if await begin(interaction, "either"):
            now = int(time())
            extra = ""
            if hour == -1:
                manager.db.execute("DELETE FROM digest WHERE owner=?", (str(config.owner_id),))
                extra = "\nDaily digest disabled."
            elif hour is not None:
                manager.db.execute(
                    "INSERT OR REPLACE INTO digest VALUES (?,?,?)",
                    (str(config.owner_id), hour, (now - hour * 3600) // 86400),
                )
                extra = f"\nDaily digest enabled for {hour:02d}:00 UTC in the parent channel."
            await interaction.edit_original_response(content=manager.summary(now) + extra)

    @tree.command(
        guild=scope,
        description="Set or replace this read-only thread’s schedule. Stores the prompt locally.",
    )
    async def schedule(
        interaction: discord.Interaction,
        prompt: str,
        minutes: app_commands.Range[int, 1, 525600],
        repeat: Literal["once", "daily", "weekly"] = "once",
        runs: app_commands.Range[int, 1, None] = 1,
    ):
        if await begin(interaction):
            period = {"once": 0, "daily": 86400, "weekly": 604800}[repeat]
            result = manager.schedule(
                interaction.channel.id, prompt, int(time()) + minutes * 60, period, runs
            )
            await interaction.edit_original_response(content=result)

    @tree.command(guild=scope, description="Cancel future scheduled turns in this thread.")
    async def unschedule(interaction: discord.Interaction):
        if await begin(interaction):
            await interaction.edit_original_response(
                content=manager.unschedule(interaction.channel.id)
            )

    @tree.command(
        guild=scope,
        description="Inspect pending replies or queue a separate turn without steering current work.",
    )
    @app_commands.describe(
        prompt="Run this as a separate turn after current work, or immediately if idle."
    )
    async def queue(
        interaction: discord.Interaction,
        drop: app_commands.Range[int, 1, None] | None = None,
        resume: bool = False,
        prompt: str | None = None,
        page: app_commands.Range[int, 1, None] = 1,
    ):
        if await begin(interaction):
            tid = interaction.channel.id
            manager._thread(tid)
            if prompt is not None:
                if drop is not None or resume:
                    raise UserError("Choose only one of prompt, drop or resume.")
                await manager.reply(tid, prompt, client.card(interaction.channel))
                await interaction.edit_original_response(content="Submitted as a separate turn.")
                return
            if resume:
                if drop is not None:
                    raise UserError("Choose either drop or resume.")
                await interaction.edit_original_response(content=manager.resume_queue(tid))
                return
            if drop is not None:
                manager.drop(tid, drop - 1)
            await interaction.edit_original_response(content=manager.queue_page(tid, page))

    @tree.command(
        guild=scope,
        description="Stop this turn, discard queued messages and send a replacement prompt.",
    )
    async def redirect(interaction: discord.Interaction, prompt: str):
        if await begin(interaction):
            if not prompt.strip():
                raise UserError("Include a replacement prompt.")
            tid = interaction.channel.id
            await manager.stop(tid)
            card = client.card(interaction.channel)
            await card(f"**Redirected**\n{prompt}")
            await manager.reply(tid, prompt, card)
            await interaction.edit_original_response(content="Sent the replacement prompt.")

    @tree.command(
        guild=scope, description="Show Git branch and changed files without using a model."
    )
    async def diff(interaction: discord.Interaction):
        if await begin(interaction):
            row = manager._thread(interaction.channel.id)
            await interaction.edit_original_response(content=await changes(row["cwd"]))

    @tree.command(
        guild=scope, description="Resend the last answer and linked files without running an agent."
    )
    async def resend(interaction: discord.Interaction):
        if not await begin(interaction):
            return
        thread = interaction.channel
        row = manager._thread(thread.id)
        previous = await last_answer(thread, client.user.id, config.owner_id)
        if previous is None:
            await interaction.edit_original_response(
                content="No previous Nightwire answer found in this thread."
            )
            return
        if manager._thread(thread.id)["cwd"] != row["cwd"]:
            raise UserError("Thread workspace changed. Try again.")
        heading, text = previous
        card = Card(thread, config, manager)
        card.identity(row["agent"], "solo", row["cwd"])
        await card.answer(text, heading=heading)
        await interaction.edit_original_response(
            content="Resent the last answer without calling an agent."
        )

    @tree.command(guild=scope, description="Show this conversation’s current state.")
    async def status(interaction: discord.Interaction):
        if await begin(interaction):
            tid = interaction.channel.id
            result = manager.status(tid)
            result += "\n" + await usage.context(manager, tid, False)
            await interaction.edit_original_response(content=result)

    @tree.command(
        guild=scope,
        description="Inspect this thread’s context or browse linked sessions from the private parent.",
    )
    async def context(interaction: discord.Interaction, page: app_commands.Range[int, 1, None] = 1):
        if not await begin(interaction, "either"):
            return
        if valid_thread(interaction.channel, config):
            result = await usage.context(manager, interaction.channel.id)
        else:
            result = await usage.overview(manager, page)
        await interaction.edit_original_response(content=result)

    @tree.command(
        name="usage",
        guild=scope,
        description="Check Codex limits and API grant, or configure hourly reports.",
    )
    @app_commands.describe(
        hourly="Enable or disable hourly usage posts. Omit to keep your setting.",
        api_balance="Remaining promotional API balance in USD from Credit grants. Pair with renews.",
        renews="Expected renewal date from billing, YYYY-MM-DD. Pair with api_balance.",
        clear_api="Remove the saved API grant and renewal date.",
    )
    async def usage_command(
        interaction: discord.Interaction,
        hourly: bool | None = None,
        api_balance: float | None = None,
        renews: str | None = None,
        clear_api: bool = False,
    ):
        if not await begin(interaction, "either"):
            return
        now = int(time())
        credits.configure(manager, now, api_balance, renews, clear_api)
        row = reporting(manager, now, hourly)
        setting = (
            f"Hourly reports on · next in <#{config.channel_id}> <t:{row['next_due']}:R>"
            if row
            else "Hourly reports off"
        )
        message, _ = await usage.report(manager, now)
        await interaction.edit_original_response(content=message + "\n" + setting)

    @tree.command(guild=scope, description="Cancel active and queued requests in this thread.")
    async def stop(interaction: discord.Interaction):
        if await begin(interaction):
            await interaction.edit_original_response(
                content=await manager.stop(interaction.channel.id)
            )

    @tree.command(
        guild=scope, description="End this session, cancel scheduled work and archive the thread."
    )
    async def close(interaction: discord.Interaction):
        if not await begin(interaction):
            return
        thread = interaction.channel
        if not await manager.terminate(thread.id):
            raise UserError("No open Nightwire session in this thread.")
        result = "Session ended. Queued and scheduled work cleared. Local CLI history remains."
        await interaction.edit_original_response(content=result)
        try:
            await thread.edit(archived=True)
        except discord.HTTPException:
            await interaction.edit_original_response(
                content=result + " Archive this thread manually."
            )

    @tree.command(
        guild=scope, description="Start fresh and clear the schedule. Discord history remains."
    )
    async def reset(interaction: discord.Interaction):
        if await begin(interaction):
            try:
                result = await manager.reset(interaction.channel.id)
            except UserError as exc:
                result = str(exc)
            await interaction.edit_original_response(content=result)

    @tree.command(
        guild=scope,
        description="Show running and previous releases, uptime, CLI availability and queue depth.",
    )
    async def health(interaction: discord.Interaction):
        if await begin(interaction, "either"):
            await interaction.edit_original_response(
                content=client.maintenance.health()
                + "\n"
                + f"Since startup · {client.disconnects} disconnects · {client.missed_commands} expired commands\n"
                + client.inbox.status()
                + "\n"
                + manager.power.status()
            )

    @tree.command(
        guild=scope,
        description="Check all linked threads for missed replies and retry unavailable queues.",
    )
    async def recover(interaction: discord.Interaction):
        if await begin(interaction, "either"):
            if manager.draining:
                raise UserError("Recovery resumes after maintenance.")
            count = await client.inbox.scan()
            await interaction.edit_original_response(
                content=f"Recovered {count} missed replies. {client.inbox.status()}\nCheck /board inbox:True for interrupted work."
            )

    @tree.command(name="gpu", guild=scope, description="Test CUDA inside the ordinary Codex shell.")
    async def gpu_check(interaction: discord.Interaction):
        if await begin(interaction, "either"):
            await interaction.edit_original_response(content=await gpu.probe())

    @tree.command(
        guild=scope,
        description="Prevent idle sleep only while agents work. Omit enabled to check status.",
    )
    @app_commands.describe(test="Briefly request and release a sleep block to verify this host.")
    async def awake(
        interaction: discord.Interaction, enabled: bool | None = None, test: bool = False
    ):
        if await begin(interaction, "either"):
            if enabled is not None:
                manager.keep_awake(enabled)
            result = await manager.power.probe() if test else ""
            await interaction.edit_original_response(
                content=(manager.power.status() + "\n" + result).strip()
            )

    async def maintenance_request(i, action, force=False):
        if not await begin(i, "either"):
            return
        acknowledged = asyncio.Event()
        message = client.maintenance.request(
            action, i.channel.id, force=force, acknowledged=acknowledged
        )
        try:
            await i.edit_original_response(content=message)
        finally:
            acknowledged.set()

    @tree.command(guild=scope, description="Restart the current release after active turns finish.")
    @app_commands.describe(force="Interrupt active turns now. Already completed edits remain.")
    async def restart(interaction: discord.Interaction, force: bool = False):
        await maintenance_request(interaction, "restart", force)

    @tree.command(
        guild=scope,
        description="Wait for active turns, test a snapshot and deploy it with automatic rollback.",
    )
    @app_commands.describe(
        source="github fetches origin/main. local deploys the checkout including uncommitted edits."
    )
    async def update(
        interaction: discord.Interaction, source: Literal["github", "local"] = "github"
    ):
        await maintenance_request(interaction, "update" if source == "github" else "local")

    @tree.command(
        guild=scope, description="Return to the previous healthy release after active turns finish."
    )
    async def rollback(interaction: discord.Interaction):
        await maintenance_request(interaction, "rollback")

    @tree.command(
        guild=scope,
        description="Request a Nightwire edit and deploy the local checkout after the answer and tests.",
    )
    async def ship(interaction: discord.Interaction, prompt: str):
        if not await begin(interaction):
            return
        admin = client.maintenance
        admin.available()
        tid = interaction.channel.id
        row = manager.idle(tid)
        prefs = manager.prefs(tid)
        if (
            not admin.source
            or Path(row["cwd"]) != Path(admin.source).resolve()
            or not row["writable"]
            or prefs["strategy"] == "compare"
            or prefs["persona"] in ("architect", "reviewer")
        ):
            raise UserError(
                "Use /ship in a writable Nightwire checkout thread with an editing persona."
            )
        if not prompt.strip():
            raise UserError("Include the change you want.")

        class ShipCard(Card):
            async def finish(self, answer):
                await super().finish(answer)
                try:
                    admin.request("local", tid)
                except UserError as exc:
                    await self(f"Deployment skipped. {exc}")

        card = ShipCard(interaction.channel, config, manager, notify=notify_setting(prefs))
        await manager.reply(tid, prompt, card)
        await interaction.edit_original_response(
            content=(
                "Edit requested. After the reply, Nightwire will test and deploy the entire local checkout. "
                "Use /stop to cancel the turn before it finishes."
            )
        )

    @tree.command(
        guild=scope, description="Preview or change the Nightwire bot avatar across all servers."
    )
    @app_commands.describe(
        style="Choose a built-in icon. An uploaded image overrides this choice.",
        image="Optional square PNG or JPEG up to 4 MiB. This becomes public if applied.",
        apply="False previews privately. True changes the bot profile everywhere.",
    )
    async def avatar(
        interaction: discord.Interaction,
        style: Literal["nightwire", "aurora", "sunset"] = "nightwire",
        image: discord.Attachment | None = None,
        apply: bool = False,
    ):
        if not await begin(interaction, "either"):
            return
        if image is None:
            data = await asyncio.to_thread(icons.avatar, style)
            filename = f"{style}.png"
        else:
            try:
                icon = (
                    await with_attachments("avatar", [image])
                    if Path(image.filename).suffix.lower() in {".png", ".jpg", ".jpeg"}
                    else None
                )
            except AttachmentError as exc:
                raise UserError(str(exc)) from None
            if not isinstance(icon, Screenshot):
                raise UserError("Choose a PNG or JPEG up to 4 MiB.")
            data = icon.data
            filename = "avatar." + icon.extension
        if not apply:
            with io.BytesIO(data) as stream:
                file = discord.File(stream, filename=filename)
                await interaction.edit_original_response(
                    content="Private preview. Repeat /avatar with the same choice and apply:True to change the bot profile across all servers.",
                    attachments=[file],
                )
            return
        if not owner(interaction) or not (
            private_parent(interaction.channel, config) or valid_thread(interaction.channel, config)
        ):
            raise UserError("Channel access changed. Try again in the private parent.")
        try:
            await client.user.edit(avatar=data)
        except (discord.HTTPException, discord.RateLimited, ValueError):
            raise UserError(
                "Discord could not update the avatar. Check the image and wait before retrying."
            ) from None
        await interaction.edit_original_response(
            content="Nightwire’s bot avatar was updated across all servers. Discord may cache the old icon briefly."
        )

    @tree.command(guild=scope, description="Browse Nightwire commands and examples privately.")
    @app_commands.describe(
        topic="Search by command or keyword, such as status, effort, queue or audio."
    )
    async def help(interaction: discord.Interaction, topic: str = ""):
        if await begin(interaction, "either"):
            await interaction.edit_original_response(content=guide(topic))

    @help.autocomplete("topic")
    async def help_topics(i: discord.Interaction, current: str):
        if not owner(i) or not (
            private_parent(i.channel, config) or valid_thread(i.channel, config)
        ):
            return []
        return [
            app_commands.Choice(name=GUIDES[key][0], value=key) for key in matches(current)[:25]
        ]

    @tree.error
    async def command_error(interaction: discord.Interaction, error: app_commands.AppCommandError):
        cause = getattr(error, "original", error)
        if isinstance(cause, discord.HTTPException) and cause.code in (10062, 40060):
            # An expired or already acknowledged token cannot receive another response.
            log.warning("Discord interaction unavailable (code %s)", cause.code)
            return
        log.error("Discord command failed (%s)", type(cause).__name__, extra={"failure": cause})
        message = (
            str(cause)
            if isinstance(cause, UserError)
            else "Command failed. Check bot permissions and try again."
        )
        try:
            async with asyncio.timeout(5):
                if interaction.response.is_done():
                    await interaction.edit_original_response(content=message)
                else:
                    await interaction.response.send_message(message, ephemeral=True)
        except Exception as exc:
            # The gateway can disappear between a command and its error response.
            log.warning("Could not deliver command error (%s)", type(exc).__name__)

    return client
