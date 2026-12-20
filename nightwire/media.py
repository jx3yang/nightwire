"""One owner-supplied screenshot per message."""

import base64
from contextlib import contextmanager
from dataclasses import dataclass
from pathlib import Path
from tempfile import TemporaryDirectory


@dataclass(frozen=True)
class Screenshot:
    text: str
    data: bytes
    extension: str

    @contextmanager
    def local_path(self):
        with TemporaryDirectory(prefix="nightwire-") as tmp:
            path = Path(tmp) / ("screenshot." + self.extension)
            path.write_bytes(self.data)
            yield path


def codex_input(prompt: str, image_path: Path | None):
    items = [{"type": "text", "text": prompt, "text_elements": []}]
    if image_path:
        items.append({"type": "localImage", "path": str(image_path)})
    return items


def claude_content(prompt: str, image_path: Path | None):
    if not image_path:
        return prompt
    source = {
        "type": "base64",
        "media_type": "image/" + image_path.suffix[1:],
        "data": base64.b64encode(image_path.read_bytes()).decode("ascii"),
    }
    return [{"type": "image", "source": source}, {"type": "text", "text": prompt}]
