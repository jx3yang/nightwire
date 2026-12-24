import io
import unittest
from types import SimpleNamespace
from unittest.mock import AsyncMock, Mock, patch

import discord
from PIL import Image

from nightwire import diagrams
from nightwire.equations import readable, render, sections
from nightwire.presentation import TurnCard, last_answer, matches_rendered_answer


class Equations(unittest.TestCase):
    def test_inline_and_display(self):
        text = r"Use $x_i^2$ and \(\alpha \leq \beta\). $$a+b$$ Then \[x^2\]"
        self.assertEqual(list(sections(text)), [("Use xᵢ² and α ≤ β. ", "a+b"), (" Then ", "x^2")])
        self.assertEqual(readable(r"\frac{1}{2}"), "(1)/(2)")
        self.assertEqual(readable(r"\sqrt{x}"), "√(x)")

    def test_nightwire_theme(self):
        source = "flowchart TD\nA{Ready?} -->|Yes| B[Run]\nA -->|No| C[Wait]\nB --> A"
        block = f"```mermaid\n{source}\n```"
        png = diagrams.render(diagrams.Diagram(block, source))
        self.assertEqual(diagrams.original(png), block)
        with Image.open(io.BytesIO(png)) as image:
            palette = {
                color for count, color in image.convert("RGB").getcolors(1_000_000) if count > 10
            }
        for color in ("0D1626", "182B42", "27304D", "61DBE7", "65E6A8", "FF8996"):
            self.assertIn(tuple(bytes.fromhex(color)), palette, color)

    def test_literals(self):
        text = r"""From $5 to $10. Escaped \$5. `$x_i$` and ``\[x\]``
```latex
\[\sum_{i=0}^n i\]
```
~~~
$$a+b$$
~~~
Unclosed \[x"""
        self.assertEqual(list(sections(text)), [(text, None)])

    def test_unsupported_and_oversized(self):
        for expression in (r"\unknowncommand{x}", r"\hspace{100000000}", "x" * 1201):
            self.assertIsNone(render(expression))


class MathDelivery(unittest.IsolatedAsyncioTestCase):
    def setUp(self):
        self.thread = Mock(spec=discord.Thread)
        self.thread.permissions_for.return_value.attach_files = True
        self.card = TurnCard(self.thread, SimpleNamespace(owner_id=123))
        self.enterContext(patch("nightwire.discord_bot.valid_thread", return_value=True))

    async def test_cache_example(self):
        text = r"""Without caching
\[
\sum_{i=0}^{49}(10000+2000i)
=2,950,000
\]

With ideal incremental caching
\[
10000+49(2000)=108,000
\]
All done."""
        images = []

        async def capture(content, *, file=None, allowed_mentions, **kwargs):
            self.assertFalse(allowed_mentions.everyone)
            if file:
                images.append((content, file.description, file.fp.read(8)))

        self.thread.send.side_effect = capture
        await self.card(text)
        self.assertEqual(
            [i[0] for i in images], ["Without caching", "With ideal incremental caching"]
        )
        self.assertTrue(all(i[2] == b"\x89PNG\r\n\x1a\n" for i in images))
        self.assertIn(r"\sum", images[0][1])
        self.assertEqual(self.thread.send.await_args.args[0], "All done.")

    async def test_no_permission_and_invalid_formula(self):
        self.thread.permissions_for.return_value.attach_files = False
        await self.card(r"Result \[x^2=4\]")
        self.assertEqual(self.thread.send.await_args.args[0], "Result \nx²=4")
        self.thread.permissions_for.return_value.attach_files = True
        await self.card(r"$$\unknowncommand{x}$$")
        self.assertEqual(self.thread.send.await_args.args[0], r"`\unknowncommand{x}`")

    async def test_upload_failure_never_repeats_preceding_chunks(self):
        async def reject(content, **kwargs):
            if "file" in kwargs:
                raise discord.HTTPException(Mock(status=403, reason="denied"), "denied")

        self.thread.send.side_effect = reject
        await self.card("a" * 2500 + r"\[x^2\]")
        delivered = "".join(
            c.args[0] for c in self.thread.send.await_args_list if "file" not in c.kwargs
        )
        self.assertEqual(delivered, "a" * 2500 + "\nx²")

    async def test_replay_formatted_multi_message_answer(self):
        heading = "**🔷 Codex**\n"
        formula = "x" + " " * 520 + "+y"
        text = (
            "Area $x^2$\n\n|A|B|\n|---|---|\n|1|2|\n\n" + "more " * 610 + "$$" + formula + "$$\nEnd"
        )
        messages = []

        async def capture(content, *, file=None, **kwargs):
            attachments = []
            if file:
                attachments.append(
                    SimpleNamespace(
                        filename=file.filename,
                        description=file.description,
                        read=AsyncMock(return_value=file.fp.read()),
                    )
                )
            messages.append(
                SimpleNamespace(
                    author=SimpleNamespace(id=1),
                    webhook_id=None,
                    flags=SimpleNamespace(suppress_notifications=False),
                    components=[],
                    content=content or "",
                    attachments=attachments,
                )
            )

        async def history(**kwargs):
            for message in reversed(messages):
                yield message

        self.thread.send.side_effect = capture
        self.thread.history = history
        await self.card(text, heading=heading, ping_owner=True)
        _, replay = await last_answer(self.thread, 1, 123)
        self.assertIn(formula, replay)
        self.assertTrue(matches_rendered_answer(text, replay, heading, 123))
        self.assertFalse(matches_rendered_answer(text + " altered", replay, heading, 123))

    async def test_diagram_replay(self):
        heading = "**🔷 Codex**\n"
        block = (
            "```mermaid\nflowchart TD\n" + "%% comment\n" * 100 + "A{OK?} -->|Yes| B\nB --> A\n```"
        )
        images = []

        async def capture(content, *, file, **kwargs):
            self.assertEqual(file.filename, "mermaid-1.png")
            png = file.fp.read()
            self.assertTrue(png.startswith(b"\x89PNG"))
            images.append(SimpleNamespace(filename=file.filename, read=AsyncMock(return_value=png)))

        self.thread.send.side_effect = capture
        await self.card("Loop\n" + block, heading=heading)

        async def history(**kwargs):
            yield SimpleNamespace(
                author=SimpleNamespace(id=1),
                webhook_id=None,
                flags=SimpleNamespace(suppress_notifications=False),
                components=[],
                content=heading + "Loop",
                attachments=images,
            )

        self.thread.history = history
        self.assertEqual(await last_answer(self.thread, 1, 123), (heading, "Loop\n" + block))

    async def test_diagram_fallback(self):
        block = "```mermaid\ninvalid\n```"
        await self.card(block)
        self.assertEqual(self.thread.send.await_args.args[0], block)
        self.thread.permissions_for.return_value.attach_files = False
        block = "~~~\nflowchart TD\nA --> B\n~~~"
        await self.card(block)
        self.assertEqual(self.thread.send.await_args.args[0], block)

    async def test_mixed_diagrams_and_math(self):
        block = "```\nflowchart TD\nA[Cost $x$] --> B\n```"
        await self.card(
            "Start\n" + block + "\nThen $$a+b$$\n~~~Mermaid\nsequenceDiagram\nA->>B: ok\n~~~\nEnd"
        )
        calls = self.thread.send.await_args_list
        self.assertEqual(
            [c.kwargs["file"].filename for c in calls[:-1]],
            ["mermaid-1.png", "equation-2.png", "mermaid-3.png"],
        )
        self.assertEqual(calls[-1].args[0], "End")
        for literal in [
            block.replace("```\n", "```python\n"),
            block[:-3],
            "````markdown\n" + block + "\n````",
        ]:
            self.assertEqual(list(sections(literal)), [(literal, None)])
