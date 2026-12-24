"""Render fenced Mermaid locally and keep the complete source for /resend."""

import io
import re
import subprocess
import sys
from dataclasses import dataclass

from PIL import Image, PngImagePlugin


@dataclass(frozen=True)
class Diagram:
    block: str
    source: str


def parse(block, fence):
    opening, _, rest = block.strip().partition("\n")
    source, _, closing = rest.rpartition("\n")
    if closing.strip() != fence or not source.strip():
        return None
    language = opening[len(fence) :].strip().lower()
    if language == "mermaid" or (
        language in ("", "text", "plaintext")
        and re.match(
            r"(?:flowchart|graph)\s+(?:TD|TB|BT|LR|RL)\b|sequenceDiagram\b", source.strip()
        )
    ):
        return Diagram(block, source)
    return None


def render(diagram):
    # Keep native layout errors and slow graphs out of the Discord worker.
    result = subprocess.run(
        [sys.executable, "-I", __file__],
        input=diagram.source.encode(),
        stdout=subprocess.PIPE,
        stderr=subprocess.DEVNULL,
        timeout=10,
        check=True,
    )
    metadata = PngImagePlugin.PngInfo()
    metadata.add_itxt("Mermaid", diagram.block, zip=True)
    with Image.open(io.BytesIO(result.stdout)) as image, io.BytesIO() as output:
        image.save(output, format="PNG", pnginfo=metadata)
        return output.getvalue()


def original(data):
    with Image.open(io.BytesIO(data)) as image:
        return image.info.get("Mermaid", "")


if __name__ == "__main__":
    import mmdr

    chart = mmdr.render(sys.stdin.buffer.read().decode())
    svg = chart.svg()
    box = re.search(r'viewBox="([^"]+)"', svg)
    if not box or re.search(r"<image\b", svg, re.I):
        sys.exit(1)
    _, _, width, height = map(float, box[1].split())
    scale = min(2, 4096 / max(width, height))
    sys.stdout.buffer.write(chart.png(width=width * scale, background="#ffffff"))
