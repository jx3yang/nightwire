"""Owner-only, ephemeral navigation for saved CLI conversations."""

from dataclasses import dataclass
from pathlib import Path

import discord

from . import history
from .state import UserError

PAGE_SIZE = 5


@dataclass(frozen=True)
class Entry:
    session: history.Session
    title: str
    project: str | None

    @property
    def label(self):
        return self.project or self.session.cwd.name or "Outside projects"


async def entries(manager, agent, project, query):
    projects = manager.config.projects.copy()
    if project is not None and project not in projects:
        raise UserError("Choose a known project or leave project blank.")
    aliases: dict[Path, list[str]] = {}
    for name, path in projects.items():
        aliases.setdefault(path, []).append(name)
    result = []
    needle = query.strip().casefold()
    for session, title in await history.browse(agent, projects.get(project)):
        names = aliases.get(session.cwd, [])
        if not names and not manager.safe_directory(session.cwd):
            continue
        alias = project or (names[0] if len(names) == 1 else None)
        entry = Entry(session, title, alias)
        if any(needle in value.casefold() for value in [entry.label, title, session.id, *names]):
            result.append(entry)
    return result


def _plain(value, size):
    # Keep local titles on a single line and prevent links, mentions and markup.
    text = " ".join(value.split()).replace("`", "ˋ")
    return text if len(text) <= size else text[: size - 1] + "…"


class SessionBrowser(discord.ui.View):
    def __init__(self, manager, agent, rows, launch, allowed, page=0):
        super().__init__(timeout=300)
        self.allowed = allowed
        self.launch = launch
        self.manager = manager
        self.agent = agent
        self.rows = rows
        self.page = page
        self.busy = False
        pages = (len(rows) + PAGE_SIZE - 1) // PAGE_SIZE
        start = page * PAGE_SIZE
        lines = [f"**{agent.title()} · {len(rows)} saved sessions**  ·  Page {page + 1}/{pages}"]
        for n, entry in enumerate(rows[start : start + PAGE_SIZE], 1):
            item = entry.session
            linked = manager.linked_thread(item.id)
            status = f" · <#{linked}>" if linked else ""
            if not linked and history.codex_busy(agent, item.id):
                status = " · Open in Codex"
            title = _plain(entry.title, 60) or "Untitled"
            label = _plain(entry.label, 32)
            lines.append(
                f"**{n}**  `{label}` · <t:{int(item.updated)}:R>{status}\n`{title}`\n`{item.id}`"
            )
            button = discord.ui.Button(
                label=f"{'Open' if linked else 'Resume'} {n}",
                style=discord.ButtonStyle.secondary if linked else discord.ButtonStyle.primary,
                row=0,
            )

            async def choose(interaction, selection=entry):
                if self.busy:
                    await interaction.response.send_message(
                        "A selection is already opening.", ephemeral=True
                    )
                    return
                self.busy = True
                try:
                    await self.launch(
                        interaction,
                        self.agent,
                        selection.project,
                        "",
                        "Resumed · " + selection.session.id[-8:],
                        session=selection.session.id,
                    )
                except UserError as exc:
                    await interaction.edit_original_response(content=str(exc))
                finally:
                    self.busy = False

            button.callback = choose
            self.add_item(button)
        lines.append("Exit the terminal agent before resuming. Choose the matching number below.")
        self.content = "\n\n".join(lines)
        if pages > 1:
            for name, target in [("Previous", page - 1), ("Next", page + 1)]:
                button = discord.ui.Button(label=name, row=1, disabled=not 0 <= target < pages)

                async def move(interaction, destination=target):
                    view = SessionBrowser(manager, agent, rows, launch, allowed, destination)
                    await interaction.response.edit_message(
                        content=view.content,
                        view=view,
                        allowed_mentions=discord.AllowedMentions.none(),
                    )
                    self.stop()

                button.callback = move
                self.add_item(button)

    async def interaction_check(self, interaction):
        if self.allowed(interaction) and not self.is_finished():
            return True
        await interaction.response.send_message(
            "Open /sessions in the private channel.", ephemeral=True
        )
        return False

    async def on_error(self, interaction, error, item):
        message = "Couldn’t open the session. Run /sessions again to refresh the list."
        if interaction.response.is_done():
            await interaction.edit_original_response(content=message)
        else:
            await interaction.response.send_message(message, ephemeral=True)
