"""Render Markdown pipe tables using formatting supported by Discord."""

import re

# Treat escaped pipes and pipes inside inline code as cell content.
_TOKENS = re.compile(r"\\.|(`+)[^`\n]*?\1|\|")
_FENCE = re.compile(r"^ {0,3}(`{3,}|~{3,})")
_RULE = re.compile(r":?-+:?")


def _cells(line: str) -> list[str]:
    line = line.strip()
    if "|" not in line:
        return []
    cuts = [m.start() for m in _TOKENS.finditer(line) if m[0] == "|"]
    if not cuts:
        return []
    boundaries = [-1, *cuts, len(line)]
    cells = [
        line[left + 1 : right].strip().replace(r"\|", "|")
        for left, right in zip(boundaries, boundaries[1:])
    ]
    if cuts[-1] == len(line) - 1:
        cells.pop()
    if cuts[0] == 0:
        cells.pop(0)
    return cells


def _label(value: str) -> str:
    if len(value) > 4 and value.startswith("**") and value.endswith("**"):
        return value
    return f"**{value}**"


def _render(header, rules, rows):
    # Only rely on fixed-width padding for short, plain ASCII tables. Discord
    # renders emoji and some Unicode glyphs at different widths across clients.
    columns = list(zip(header, *rows))
    widths = [max(map(len, col)) for col in columns]
    if sum(widths) + 2 * (len(columns) - 1) <= 38 and all(
        cell.isascii() and cell.isprintable() and not re.search(r"[`*]|\]\(", cell)
        for col in columns
        for cell in col
    ):
        align = [
            str.center
            if rule.startswith(":") and rule.endswith(":")
            else str.rjust
            if rule.endswith(":")
            else str.ljust
            for rule in rules
        ]

        def line(row):
            return "  ".join(
                fn(cell, width) for fn, cell, width in zip(align, row, widths)
            ).rstrip()

        return "\n".join(
            [
                "```",
                line(header),
                line(["-" * w for w in widths]),
                *(line(row) for row in rows),
                "```",
            ]
        )

    # Stack wide rows so links stay clickable and long cells can wrap naturally.
    blocks = []
    for row in rows:
        title = _label(row[0] or "—")
        if header[0]:
            title = f"{header[0]} · {title}"
        fields = [
            f"{_label(key)}  {value or '—'}" if key else value or "—"
            for key, value in zip(header[1:], row[1:])
        ]
        blocks.append("\n".join([title, *fields]))
    return "\n\n".join(blocks)


def format_tables(text: str) -> str:
    if "|" not in text:
        return text
    lines = text.split("\n")
    output = []
    fence = ""
    i = 0
    while i < len(lines):
        line = lines[i]
        marker = _FENCE.match(line)
        if fence:
            if line.strip().startswith(fence) and not line.strip().strip(fence[0]):
                fence = ""
        elif marker:
            fence = marker[1]
        elif i + 2 < len(lines) and "|" in line and "|" in lines[i + 1]:
            rules = _cells(lines[i + 1])
            if len(rules) >= 2 and all(_RULE.fullmatch(rule) for rule in rules):
                header = _cells(line)
                if len(header) == len(rules):
                    rows = []
                    j = i + 2
                    while j < len(lines) and not _FENCE.match(lines[j]):
                        row = _cells(lines[j])
                        if len(row) != len(header):
                            break
                        rows.append(row)
                        j += 1
                    if rows:
                        output.append(_render(header, rules, rows))
                        i = j
                        continue
        output.append(line)
        i += 1
    return "\n".join(output)
