"""Per-user installation directory shared by the launcher and worker."""

import os
from pathlib import Path


PROJECTS = r"C:\Projects" if os.name == "nt" else "~/Projects"


def projects():
    return Path(PROJECTS) if os.name == "nt" else Path.home().resolve() / "Projects"


def workspace(path):
    """Reject device namespaces and WSL shares before any filesystem probe."""
    if not path.is_absolute():
        return False
    if os.name == "nt":
        from .winfiles import supported_path

        return supported_path(path)
    return True


def home():
    if os.name == "nt":
        return Path(os.environ["LOCALAPPDATA"]) / "Nightwire"
    return Path.home() / ".config/nightwire"
