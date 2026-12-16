import unittest
from types import SimpleNamespace
from unittest.mock import Mock, patch

import discord

from nightwire.equations import readable, render, sections
from nightwire.presentation import TurnCard


class Equations(unittest.TestCase):
    def test_inline_and_display(self):
        text = r"Use $x_i^2$ and \(\alpha \leq \beta\). $$a+b$$ Then \[x^2\]"
        self.assertEqual(list(sections(text)), [("Use xᵢ² and α ≤ β. ", "a+b"), (" Then ", "x^2")])
        self.assertEqual(readable(r"\frac{1}{2}"), "(1)/(2)")
        self.assertEqual(readable(r"\sqrt{x}"), "√(x)")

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
