"""Discover immediate Git checkouts without traversing project trees."""

import asyncio
import re
import sqlite3
from contextlib import closing
from pathlib import Path


def scan(root: Path, config_path: Path) -> list[Path]:
    protected = (config_path.resolve(), config_path.with_name("token").resolve())
    try:
        children = list(root.iterdir())
    except OSError:
        return []
    found = []
    for folder in children:
        if folder.name.startswith(".") or folder.is_symlink() or not folder.is_dir():
            continue
        marker = folder / ".git"
        if marker.is_symlink() or not (marker.is_dir() or marker.is_file()):
            continue
        if any(path.is_relative_to(folder) for path in protected):
            continue
        found.append(folder)
    return sorted(found, key=lambda folder: (folder.name.casefold(), folder.name))


class Discovery:
    def __init__(self, config_path: Path, manual: dict[str, Path]):
        self.root = (Path.home() / "Projects").resolve()
        self.config_path = config_path
        self.manual = manual.copy()
        self.registry = config_path.with_suffix(".aliases.sqlite")
        self.lock = asyncio.Lock()

    def initial(self) -> dict[str, Path]:
        folders = scan(self.root, self.config_path)
        if not self.registry.exists():
            self.registry.touch(mode=0o600, exist_ok=True)
        with closing(sqlite3.connect(self.registry)) as db, db:
            db.execute(
                "CREATE TABLE IF NOT EXISTS aliases (folder TEXT PRIMARY KEY, name TEXT UNIQUE)"
            )
            reserved = {
                Path(folder): name for folder, name in db.execute("SELECT folder,name FROM aliases")
            }
            return self.merge(db, folders, reserved)

    def merge(self, db, folders, reserved):
        # Keep assignments stable even if another checkout appears or disappears.
        taken = set(self.manual) | set(reserved.values())
        projects = self.manual.copy()
        for folder in folders:
            if folder in self.manual.values():
                continue
            if folder not in reserved or reserved[folder] in self.manual:
                base = re.sub("[^a-z0-9_-]+", "-", folder.name.lower()).strip("-") or "repo"
                name = base[:32]
                number = 2
                while name in taken:
                    suffix = f"-{number}"
                    name = base[: 32 - len(suffix)] + suffix
                    number += 1
                taken.add(name)
                reserved[folder] = name
                db.execute("INSERT OR REPLACE INTO aliases VALUES (?,?)", (str(folder), name))
            projects[reserved[folder]] = folder
        return projects

    async def refresh(self, projects):
        async with self.lock:
            result = await asyncio.to_thread(self.initial)
            projects.clear()
            projects.update(result)
