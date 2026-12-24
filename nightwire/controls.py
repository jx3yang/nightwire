import asyncio
import os
from pathlib import Path
from time import time_ns

import aiohttp
import discord

from . import history
from .exports import Explore, deliver_files, folder_links, output_citations
from .icons import AGENTS
from .presentation import TurnCard, matches_rendered_answer


class OwnerView(discord.ui.View):
    def __init__(self, card):
        super().__init__(timeout=None)
        self.card = card

    async def interaction_check(self, interaction):
        from .discord_bot import valid_thread

        config = self.card.config
        if (
            interaction.user.id != config.owner_id
            or interaction.user.bot
            or interaction.channel_id != self.card.thread.id
            or not valid_thread(interaction.channel, config)
            or self.card.done
            or self.card.manager.tasks.get(interaction.channel_id) is not self.card.task
        ):
            await interaction.response.send_message("This action is unavailable.", ephemeral=True)
            return False
        return True


class StopView(OwnerView):
    @discord.ui.button(label="Stop and clear queue", style=discord.ButtonStyle.danger)
    async def cancel(self, interaction, button):
        await interaction.response.defer(ephemeral=True, thinking=True)
        if (
            self.card.done
            or self.card.manager.tasks.get(interaction.channel_id) is not self.card.task
        ):
            result = "This turn already ended."
        else:
            result = await self.card.manager.stop(interaction.channel_id)
        await interaction.edit_original_response(content=result)


class Decision(OwnerView):
    def __init__(self, card, choices):
        super().__init__(card)
        self.selected = None
        for label in choices:
            style = discord.ButtonStyle.secondary
            if choices == ["Deny", "Allow once"] and label == "Allow once":
                style = discord.ButtonStyle.danger
            button = discord.ui.Button(label=label, style=style)

            async def pick(interaction, value=label):
                if self.is_finished():
                    return
                self.selected = value
                self.stop()
                await interaction.response.defer()

            button.callback = pick
            self.add_item(button)


class Card(TurnCard):
    def __init__(self, thread, config, manager, *, notify=None):
        super().__init__(thread, config, notify=notify)
        self.manager = manager
        self.task = None
        self.agent = None

        self.root = None
        self.offered = set()
        self.generated = []
        self.replaying = False

    def generated_image(self, path):
        self.generated.append(path)

    def identity(self, agent, strategy, cwd=None):
        self.root = Path(cwd) if cwd else None
        self.started_ns = time_ns()
        self.agent = agent
        self.title = (
            AGENTS[agent]
            if strategy == "solo"
            else f"{AGENTS[agent]} + {AGENTS['claude' if agent == 'codex' else 'codex']} · {strategy.title()}"
        )
        self.answer_heading = f"**{self.title}**\n" if strategy == "solo" else ""

    async def steering_notice(self, mid, text, message):
        self._guard()
        mentions = discord.AllowedMentions.none()
        if message is not None:
            return await message.edit(content=text, allowed_mentions=mentions)
        reference = self.thread.get_partial_message(mid).to_reference(fail_if_not_exists=False)
        return await self.thread.send(
            text, reference=reference, silent=True, allowed_mentions=mentions
        )

    async def answer(self, text, *, heading="", ping_owner=False):
        rendered, folders = text, ()
        if self.root and os.name == "nt" and ("](" in text or "📁" in text):
            rendered, folders = await asyncio.to_thread(folder_links, text, self.root)
        citations = ()
        if self.root and (":codex-file-citation" in rendered or "📄" in rendered):
            rendered, citations = output_citations(rendered, self.root)
        await self(rendered, heading=heading, ping_owner=ping_owner)
        if self.root:
            try:
                if self.agent == "codex" and not self.generated and self.answer_heading:
                    # Some CLI versions only record generation events in the saved rollout.
                    row = self.manager._thread(self.thread.id)
                    session = row["session"] if "session" in row.keys() else None
                    self.generated = await asyncio.to_thread(
                        history.replay_images,
                        session,
                        text,
                        None if self.replaying else self.started_ns,
                        matches_rendered=lambda source: matches_rendered_answer(
                            source, text, heading, self.config.owner_id
                        ),
                    )
                await deliver_files(self, rendered, citations)
                for folder in folders:
                    self._guard()
                    await self.thread.send(
                        f"📁 `{folder}`", silent=True,
                        view=Explore(self.manager, self.thread.id, self.root, folder),
                        allowed_mentions=discord.AllowedMentions.none(),
                    )
            except (discord.HTTPException, aiohttp.ClientError, OSError):
                # Attachment delivery is optional once the answer has arrived.
                pass

    async def start(self, text):
        self.task = asyncio.current_task()
        self.controls = StopView(self)
        # Interrupted turns may never reach TurnCard._end.
        self.task.add_done_callback(self._retire)
        if self.agent:
            text = text.removeprefix(f"**{self.agent}** · ")
        await super().start(text)

    def _retire(self, task):
        self.controls.stop()

    async def _end(self, state, notice=None):
        try:
            await super()._end(state, notice)
        finally:
            if self.controls and self.controls.is_finished():
                self.task.remove_done_callback(self._retire)

    async def ask(self, question, choices):
        self._guard()
        labels = choices
        if any(len(value.encode("utf-16-le")) > 160 or "\n" in value for value in choices):
            labels = [str(i) for i in range(1, len(choices) + 1)]
            question += "\n" + "\n".join(f"{n}. {text}" for n, text in zip(labels, choices))
        view = Decision(self, labels)
        message = None
        try:
            await self("**Waiting for your decision**\n" + question)
            mentions = discord.AllowedMentions.none()
            label = "Choose below to continue, or use /stop to cancel."
            if self.notify:
                mentions.users = [discord.Object(id=self.config.owner_id)]
                label = f"<@{self.config.owner_id}> " + label
            message = await self.thread.send(label, view=view, allowed_mentions=mentions)
            await view.wait()
            self._guard()
            return choices[labels.index(view.selected)] if view.selected else None
        finally:
            view.stop()
            if message:
                result = (
                    f"Selected · {view.selected}" if view.selected else "Closed without approval."
                )
                try:
                    await message.edit(
                        content=result, view=None, allowed_mentions=discord.AllowedMentions.none()
                    )
                except (discord.HTTPException, aiohttp.ClientError, OSError):
                    pass
