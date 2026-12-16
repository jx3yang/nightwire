import unittest

from nightwire.presentation import chunks
from nightwire.tables import format_tables


class TableTests(unittest.TestCase):
    def test_project_status(self):
        source = """**Project status · December 16, 2026**
| Area | Status | Progress |
|---|---|---|
| M1 — Core infrastructure | ✅ Implemented | Offline demo, SQLite catalog, CLI, web UI and CI |
| Catalog | ✅ Research-ready | 18,313 anime titles, 15,662 synopses |
| Multi-title recommendations | 🟡 Implemented | Independent relevance evaluation pending |
| Public deployment | ⚪ Pending | Licensing, content policy and release validation |
Next steps"""
        result = format_tables(source)
        self.assertNotIn("|", result)
        self.assertIn("**Catalog**\n**Status**  ✅ Research-ready", result)
        self.assertIn("**Progress**  18,313 anime titles, 15,662 synopses", result)
        self.assertEqual(result.count("**Status**"), 4)
        self.assertTrue(result.endswith("release validation\nNext steps"))

    def test_alignment(self):
        result = format_tables("Task | Count\n:---|---:\nTest | 5\nBuild | 301")
        self.assertEqual(result, "```\nTask   Count\n-----  -----\nTest       5\nBuild    301\n```")

    def test_literal_pipes_and_links(self):
        source = "| A | B |\n|-|-|\n| `x|y` | [guide](https://example.com) |\n| a\\|b | |"
        result = format_tables(source)
        for cell in ("`x|y`", "a|b", "[guide](https://example.com)", "—"):
            self.assertIn(cell, result)

    def test_code_and_prose(self):
        source = "a | b\n--- | ---\nx | y"
        for fence in ("```", "~~~", "````"):
            example = f"{fence}md\n{source}\n{fence}"
            self.assertEqual(format_tables(example), example)
        prose = "ls | grep test\nfoo | bar\n|---|---|\nhello"
        self.assertEqual(format_tables(prose), prose)

    def test_long_and_multiple(self):
        table = "| Item | Value |\n|-|-|\n" + "".join(f"| row{x} | {x} |\n" for x in range(400))
        parts = list(chunks(format_tables(table + "\n" + table)))
        self.assertGreater(len(parts), 2)
        self.assertTrue(
            all(len(p.encode("utf-16-le")) <= 4000 and p.count("```") % 2 == 0 for p in parts)
        )
        self.assertEqual("".join(parts).count("row399"), 2)
