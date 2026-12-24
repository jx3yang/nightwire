"""Render fenced Mermaid locally and keep the complete source for /resend."""

import io
import re
import subprocess
import sys
import xml.etree.ElementTree as ET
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


BACKGROUND = "#0D1626"
THEME = """---
config:
  theme: base
  look: classic
  themeVariables:
    primaryColor: "#182B42"
    primaryTextColor: "#F3F8FE"
    primaryBorderColor: "#3F6280"
    lineColor: "#61DBE7"
    background: "#0D1626"
    edgeLabelBackground: "#0D1626"
    fontFamily: "Ubuntu, sans-serif"
    fontSize: "14px"
    actorTextColor: "#F3F8FE"
    actorLineColor: "#61DBE7"
    signalColor: "#61DBE7"
    signalTextColor: "#F3F8FE"
  flowchart:
    wrappingWidth: 260
    rankSpacing: 30
    padding: 8
    diagramPadding: 18
---
"""


def style_flowchart(root):
    # mmdr stores edge text in SVG definitions referenced by the label group.
    definitions = {node.get("id"): node for node in root.iter() if node.get("id")}
    colors = {"yes": "#65E6A8", "no": "#FF8996"}
    branches = {}
    for label in root.findall(".//*[@class='edgeLabel']/*[@data-id]"):
        use = label.find(".//{*}use")
        if use is None:
            continue
        ref = definitions.get(use.get("href", "").removeprefix("#"))
        if ref is None:
            continue
        color = colors.get("".join(ref.itertext()).strip().lower())
        if color:
            branches[label.get("data-id")] = color
            for text in ref.findall(".//{*}text"):
                text.set("style", text.get("style", "") + f";fill:{color};font-weight:bold")
    for node in root.iter():
        if node.get("data-edge") == "true":
            color = branches.get(node.get("data-id"), "#61DBE7")
            node.set("style", f"stroke:{color};stroke-width:2px;" + node.get("style", ""))
        elif "label-container" in node.get("class", "").split():
            if node.tag.endswith("}rect"):
                node.set("rx", "10")
            elif node.tag.endswith("}polygon") and len(node.get("points", "").split()) == 4:
                node.set("style", "fill:#27304D;stroke:#A999EF")


if __name__ == "__main__":
    import mmdr
    import novasvg

    source = sys.stdin.buffer.read().decode().lstrip()
    # Respect agent-supplied Mermaid front matter without adding a second header.
    custom = source.startswith("---")
    svg = mmdr.render(source if custom else THEME + source).svg()
    if re.search(r"<image\b", svg, re.I):
        sys.exit(1)
    root = ET.fromstring(svg)
    if not custom and root.get("class") == "flowchart":
        ET.register_namespace("", "http://www.w3.org/2000/svg")
        style_flowchart(root)
        svg = ET.tostring(root, encoding="unicode")
    _, _, width, height = map(float, root.attrib["viewBox"].split())
    scale = min(2, 4096 / max(width, height))
    doc = novasvg.Document.load_from_data(svg)
    bitmap = doc.render_to_bitmap(
        round(width * scale), -1, novasvg.Color("#ffffff" if custom else BACKGROUND)
    )
    sys.stdout.buffer.write(bitmap.to_png())
