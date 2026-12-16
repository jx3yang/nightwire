"""One owner-supplied screenshot per message."""

import base64
from dataclasses import dataclass
from pathlib import Path


@dataclass(frozen=True)
class Screenshot:
    text: str
    data: bytes
    extension: str


def claude_content(prompt: str, image_path: Path | None):
    if not image_path:
        return prompt
    source = {
        "type": "base64",
        "media_type": "image/" + image_path.suffix[1:],
        "data": base64.b64encode(image_path.read_bytes()).decode("ascii"),
    }
    return [{"type": "image", "source": source}, {"type": "text", "text": prompt}]
