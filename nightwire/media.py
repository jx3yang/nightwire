"""Image inputs for agent adapters."""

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


ImagePaths = Path | list[Path] | None


def image_paths(value: ImagePaths):
    return [value] if isinstance(value, Path) else value or []


def codex_input(prompt: str, image_path: ImagePaths):
    items = [{"type": "text", "text": prompt, "text_elements": []}]
    for path in image_paths(image_path):
        items.append({"type": "localImage", "path": str(path)})
    return items


def claude_content(prompt: str, image_path: ImagePaths):
    if not image_path:
        return prompt
    items = []
    for path in image_paths(image_path):
        source = {
            "type": "base64",
            "media_type": "image/" + path.suffix[1:],
            "data": base64.b64encode(path.read_bytes()).decode("ascii"),
        }
        items.append({"type": "image", "source": source})
    return [*items, {"type": "text", "text": prompt}]
