"""Build a tested standalone Nightwire release. No imports from the checkout's bot."""

import hashlib
import importlib.metadata
import importlib.util
import json
import os
import re
import secrets
import shutil
import signal
import subprocess
import sys
import tempfile
import tomllib
import venv
from pathlib import Path

ROOT_FILES = ("pyproject.toml", "supervisor.py", "releases.py")
SCOPE = (*ROOT_FILES, "nightwire", "tests")
ORIGIN = re.compile(
    r"(?:https://github\.com/|git@github\.com:|ssh://git@github\.com/)jx3yang/nightwire(?:\.git)?"
)
MODULE = re.compile(r"(?:nightwire|tests)/(?:[a-zA-Z_]\w*/)*[a-zA-Z_]\w*\.py")


class BuildError(RuntimeError):
    """User-safe build failure. Test output and Git remote URLs are never relayed."""


def _run(cwd, args, reason, *, timeout=30, env=None):
    if env is None:
        env = {k: os.environ[k] for k in ("HOME", "SSH_AUTH_SOCK") if k in os.environ}
        env.update(
            PATH=os.defpath,
            GIT_TERMINAL_PROMPT="0",
            GIT_SSH_COMMAND="ssh -o BatchMode=yes -o StrictHostKeyChecking=yes",
        )
    proc = subprocess.Popen(
        args,
        cwd=cwd,
        env=env,
        start_new_session=True,
        stdin=subprocess.DEVNULL,
        stdout=subprocess.PIPE if args[0] == "git" else subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
    )
    try:
        output, _ = proc.communicate(timeout=timeout)
    except BaseException as exc:
        try:
            os.killpg(proc.pid, signal.SIGKILL)
        except ProcessLookupError:
            pass
        proc.wait()
        if isinstance(exc, subprocess.TimeoutExpired):
            raise BuildError(f"{reason} Timed out.") from None
        raise
    if proc.returncode:
        raise BuildError(reason)
    return output


def _git(source, *args, reason="Cannot read the Nightwire Git checkout.", timeout=30):
    return _run(
        source,
        ["git", "-c", "core.hooksPath=/dev/null", "-c", "core.fsmonitor=false", *args],
        reason,
        timeout=timeout,
    )


def _fetch(source):
    remote = _git(source, "remote", "get-url", "origin").decode().strip()
    if not ORIGIN.fullmatch(remote):
        raise BuildError("Update requires the official Nightwire GitHub origin.")
    if _git(source, "status", "--porcelain", "--untracked-files=all", "--", *SCOPE):
        raise BuildError("Commit local Nightwire changes before updating from GitHub.")
    # Fetch one ref by its verified URL. Validate both local and tracking
    # history before touching origin/main, even for an upstream force-push.
    tracking = "refs/remotes/origin/main"
    prior = _git(source, "for-each-ref", "--format=%(objectname)", tracking).decode().strip()
    temporary = f"refs/nightwire/{secrets.token_hex(12)}"
    try:
        _git(
            source,
            "fetch",
            "--no-tags",
            "--no-write-fetch-head",
            "--no-recurse-submodules",
            "--refmap=",
            remote,
            f"refs/heads/main:{temporary}",
            reason="Cannot fetch origin/main. Check GitHub access.",
            timeout=60,
        )
        candidate = _git(source, "rev-parse", temporary).decode().strip()
        for baseline in ("HEAD", prior):
            if baseline:
                _git(
                    source,
                    "merge-base",
                    "--is-ancestor",
                    baseline,
                    candidate,
                    reason="Refusing an update that omits local or previously fetched commits.",
                )
        _git(source, "update-ref", tracking, candidate, prior)
        return candidate
    finally:
        _git(source, "update-ref", "-d", temporary)


def _included(name):
    return name in ROOT_FILES or (MODULE.fullmatch(name) and "__pycache__" not in name)


def _files(source, commit, mode):
    if mode == "remote":
        tree = _git(source, "ls-tree", "-rz", commit, "--", *SCOPE)
        for entry in tree.split(b"\0"):
            if not entry:
                continue
            metadata, raw = entry.split(b"\t", 1)
            name = os.fsdecode(raw)
            if not _included(name):
                continue
            permissions, kind, oid = metadata.decode().split()
            if kind != "blob" or permissions not in {"100644", "100755"}:
                raise BuildError("Unsafe Git entry in release.")
            yield name, _git(source, "cat-file", "blob", oid)
    else:
        paths = _git(
            source,
            "ls-files",
            "--cached",
            "--others",
            "--exclude-standard",
            "-z",
            "--",
            *SCOPE,
        )
        for name in sorted(set(os.fsdecode(paths).split("\0"))):
            if not _included(name):
                continue
            path = source / name
            if path.resolve() != path or path.is_symlink():
                raise BuildError("Symlinks are not supported in release sources.")
            if not path.exists():  # unstaged deletion
                continue
            if not path.is_file():
                raise BuildError("Unexpected file type in release.")
            yield name, path.read_bytes()


def _snapshot(source, stage, mode):
    commit = (
        _fetch(source) if mode == "remote" else _git(source, "rev-parse", "HEAD").decode().strip()
    )
    manifest = {}
    for name, data in _files(source, commit, mode):
        path = stage / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(data)
        manifest[name] = hashlib.sha256(data).hexdigest()
    required = (
        *ROOT_FILES,
        "nightwire/__main__.py",
        "nightwire/__init__.py",
        "tests/__init__.py",
    )
    if not all((stage / name).is_file() for name in required) or not any(
        (stage / "tests").glob("test_*.py")
    ):
        raise BuildError("Release lacks required source or test files.")
    return {
        "mode": mode,
        "commit": commit,
        "sha256": hashlib.sha256(json.dumps(manifest, sort_keys=True).encode()).hexdigest(),
        "files": manifest,
    }


def _seal(stage, metadata):
    # A successful test must not silently rewrite the source it validated.
    for name, expected in metadata["files"].items():
        path = stage / name
        if path.resolve() != path or hashlib.sha256(path.read_bytes()).hexdigest() != expected:
            raise BuildError("Release source changed during verification.")
        path.chmod(0o400)
    for package in ("nightwire", "tests"):
        for path in (stage / package).rglob("*"):
            if path.is_symlink() or (
                path.is_file() and str(path.relative_to(stage)) not in metadata["files"]
            ):
                raise BuildError("Unexpected file in validated release.")
    record = stage / "release.json"
    with record.open("x") as file:
        json.dump(metadata, file)
    record.chmod(0o400)


def _installed(requirements):
    # Reuse installed wheels offline only when their complete dependency closure
    # matches. No checkout .pth files, editable installs or scripts are copied.
    try:
        from packaging.requirements import Requirement
    except ImportError:
        from pip._vendor.packaging.requirements import Requirement
    pending = list(requirements)
    found = {}
    while pending:
        req = Requirement(pending.pop())
        if req.marker and not req.marker.evaluate():
            continue
        if req.url or req.extras:
            return None
        try:
            dist = importlib.metadata.distribution(req.name)
        except importlib.metadata.PackageNotFoundError:
            return None
        if not req.specifier.contains(dist.version) or not dist.files:
            return None
        if dist.name not in found:
            found[dist.name] = dist
            pending.extend(dist.requires or [])
    return found.values()


def _dependencies(stage, env):
    project = tomllib.loads((stage / "pyproject.toml").read_text())["project"]
    requirements = list(project["dependencies"])
    if importlib.util.find_spec("faster_whisper"):
        requirements.append("faster-whisper")
    if project.get("name") != "nightwire" or not all(
        isinstance(r, str) and re.fullmatch(r"[a-zA-Z0-9][\w.\[\], <>!=~+*-]*", r)
        for r in requirements
    ):
        raise BuildError("Expected package names and version constraints in pyproject.toml.")
    venv.EnvBuilder(with_pip=False, symlinks=True).create(stage / ".venv")
    python = stage / ".venv/bin/python"
    installed = _installed(requirements)
    if installed is None:
        _run(
            stage,
            [
                sys.executable,
                "-I",
                "-m",
                "pip",
                "--python",
                str(python),
                "--isolated",
                "install",
                "--disable-pip-version-check",
                "--only-binary=:all:",
                *requirements,
            ],
            "Could not install release dependencies.",
            timeout=120,
            env=env,
        )
    else:
        site = next((stage / ".venv/lib").glob("python*/site-packages"))
        for dist in installed:
            root = Path(dist.locate_file("")).resolve()
            for name in dist.files:
                if name.is_absolute() or ".." in name.parts or name.suffix in {".pyc", ".pth"}:
                    continue
                path = root / name
                if not path.is_file() or path.resolve() != path:
                    raise BuildError("Unsafe or missing dependency file.")
                dest = site / name
                dest.parent.mkdir(parents=True, exist_ok=True)
                shutil.copyfile(path, dest)
    return python


def build(source: Path, releases_dir: Path, mode: str = "local") -> Path:
    """Publish a fresh tested directory atomically. Activation belongs to the supervisor."""
    if mode not in ("local", "remote"):
        raise BuildError("Unknown release source.")
    if os.environ.get("NIGHTWIRE_BUILD_TEST"):
        raise BuildError("Nested builds are disabled during release tests.")
    try:
        source = source.resolve(strict=True)
        releases_dir = releases_dir.resolve()
        releases_dir.mkdir(mode=0o700, parents=True, exist_ok=True)
        with tempfile.TemporaryDirectory(dir=releases_dir, prefix=".build-") as tmp:
            stage = Path(tmp) / "app"
            stage.mkdir(mode=0o700)
            metadata = _snapshot(source, stage, mode)
            home = Path(tmp) / "home"
            home.mkdir()
            env = {
                "HOME": str(home),
                "PATH": os.defpath,
                "PYTHONNOUSERSITE": "1",
                "PYTHONDONTWRITEBYTECODE": "1",
                "NIGHTWIRE_BUILD_TEST": "1",
                "LANG": "C.UTF-8",
            }
            python = _dependencies(stage, env)
            _run(
                stage,
                [str(python), "-m", "nightwire", "--help"],
                "Nightwire failed the startup check.",
                env=env,
            )
            _run(
                stage,
                [str(python), "-m", "unittest", "discover", "-q"],
                "Release tests failed.",
                env=env,
                timeout=120,
            )
            _seal(stage, metadata)
            release = (
                releases_dir
                / f"{mode}-{metadata['commit'][:10]}-{metadata['sha256'][:12]}-{secrets.token_hex(3)}"
            )
            stage.rename(release)
            return release
    except BuildError:
        raise
    except (
        OSError,
        ValueError,
        RuntimeError,
        KeyError,
        ImportError,
        TypeError,
        StopIteration,
    ) as exc:
        raise BuildError(f"Release preparation failed ({type(exc).__name__}).") from None
