"""Check the native Windows toolchain without starting Discord or running an agent turn."""

import importlib.metadata
import io
import json
import os
import shutil
import sqlite3
import subprocess
import sys
import tempfile
import tomllib
from pathlib import Path


def check_python():
    from packaging.requirements import Requirement
    from PIL import Image

    root = Path(__file__).resolve().parents[1]
    project = tomllib.loads((root / "pyproject.toml").read_text(encoding="utf-8"))["project"]
    print("Python", sys.version.split()[0])
    for spec in project["dependencies"]:
        requirement = Requirement(spec)
        version = importlib.metadata.version(requirement.name)
        if version not in requirement.specifier:
            raise RuntimeError(f"Installed {version} does not satisfy {spec}")
        print(requirement.name, version)

    import discord
    from matplotlib.mathtext import MathTextParser

    discord.Intents.default()
    MathTextParser("agg").parse("$x^2$")
    with sqlite3.connect(":memory:") as db:
        db.execute("SELECT 1")
    db.close()
    png = subprocess.run(
        [sys.executable, "-I", "-B", str(root / "nightwire/diagrams.py")],
        input=b"flowchart TD\n A[Host] --> B[Agent]",
        capture_output=True,
        check=True,
        timeout=15,
    ).stdout
    with Image.open(io.BytesIO(png)) as image:
        image.verify()
    print("Discord import, SQLite, math and Mermaid rendering passed")


def check_codex(path):
    # A throwaway home prevents loading the owner's sessions and integrations.
    request = {
        "id": 1,
        "method": "initialize",
        "params": {
            "clientInfo": {"name": "nightwire", "version": "0.1.0"},
            "capabilities": {"experimentalApi": True},
        },
    }
    with tempfile.TemporaryDirectory() as folder:
        result = subprocess.run(
            [path, "--enable", "default_mode_request_user_input", "app-server", "--stdio"],
            cwd=folder,
            env=dict(os.environ, CODEX_HOME=folder),
            input=json.dumps(request).encode() + b"\n",
            capture_output=True,
            check=True,
            timeout=20,
        )
    for line in result.stdout.splitlines():
        message = json.loads(line)
        if message.get("id") == 1 and message.get("result", {}).get("userAgent"):
            print("Codex app-server initialization passed")
            return
    raise RuntimeError("Codex did not acknowledge app-server initialization")


def main():
    if sys.platform != "win32":
        sys.exit("Run with a native Windows Python 3.11+ interpreter.")
    check_python()
    missing = []
    for tool in ("git", "gh", "codex"):
        path = shutil.which(tool + ".exe")
        if tool == "codex":
            # WinGet may expose a .cmd launcher. Probe the native entrypoint directly.
            launcher = shutil.which("codex")
            if launcher:
                binary = Path(launcher)
                manifest = binary.with_name("codex-package.json")
                if manifest.is_file():
                    entry = json.loads(manifest.read_text(encoding="utf-8-sig"))["entrypoint"]
                    if entry != Path(entry).name or not entry.endswith(".exe"):
                        sys.exit("Invalid Codex package entrypoint")
                    if binary.suffix.lower() == ".exe" and binary.name.lower() != entry.lower():
                        sys.exit(
                            f"Codex alias does not match the package. Launch {entry} directly."
                        )
                    path = (
                        str(binary.with_name(entry)) if binary.with_name(entry).is_file() else None
                    )
        if not path:
            missing.append(tool)
            continue
        version = subprocess.check_output([path, "--version"], text=True, timeout=15)
        print(version.splitlines()[0])
        if tool == "git":
            with tempfile.TemporaryDirectory() as folder:
                subprocess.run([path, "init", "--quiet", folder], check=True, timeout=15)
                subprocess.run(
                    [path, "-C", folder, "status", "--porcelain"], check=True, timeout=15
                )
        elif tool == "codex":
            check_codex(path)
        if tool in ("gh", "codex"):
            args = (
                ["auth", "status", "--hostname", "github.com"]
                if tool == "gh"
                else ["login", "status"]
            )
            result = subprocess.run([path, *args], capture_output=True, timeout=20)
            print(tool, "login detected" if not result.returncode else "login unconfirmed")
    if missing:
        sys.exit("Missing Windows executables on PATH: " + ", ".join(missing))
    print("Toolchain passed. This does not test the Nightwire worker or session portability.")


if __name__ == "__main__":
    os.chdir(tempfile.gettempdir())
    main()
