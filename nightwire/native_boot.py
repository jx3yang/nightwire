"""One-time handoff from pre-Rust Windows supervisors to a pinned native worker."""

import hashlib
import json
import os
import re
import subprocess
import sys
import tempfile
from pathlib import Path

CACHE = Path("native/target/nightwire-cache")
BIN = "nightwire.exe"
SOURCE = re.compile(r"native/(?:Cargo[.](?:toml|lock)|[a-z]+/(?:Cargo[.]toml|(?:src|tests)/[A-Za-z0-9_/]+[.]rs))")


def digest(files):
    """Normalize checkout line endings so local and Git tree inputs agree."""
    hashes = {
        name: hashlib.sha256(data.replace(b"\r\n", b"\n")).hexdigest()
        for name, data in files if SOURCE.fullmatch(name)
    }
    if "native/worker/src/main.rs" not in hashes or "native/Cargo.lock" not in hashes:
        raise ValueError("Incomplete Rust source.")
    return hashlib.sha256(json.dumps(hashes, sort_keys=True).encode()).hexdigest()


def local_files(source):
    native = source / "native"
    for path in [native / "Cargo.toml", native / "Cargo.lock", *native.glob("*/Cargo.toml")]:
        if path.parent.name == "target":
            continue
        if path.resolve() != path:
            raise ValueError("Unexpected link in native source.")
        yield path.relative_to(source).as_posix(), path.read_bytes()
        if path.parent != native:
            for folder in ("src", "tests"):
                for item in (path.parent / folder).rglob("*.rs"):
                    if item.resolve() != item:
                        raise ValueError("Unexpected link in Rust sources.")
                    yield item.relative_to(source).as_posix(), item.read_bytes()


def git_files(source, commit):
    # The frozen builder fetches a Git object without checking it out.
    if not re.fullmatch("[a-f0-9]{40,64}", commit):
        raise ValueError("Invalid commit.")
    from releases import _git

    import io
    import zipfile

    archive = _git(source, "archive", "--format=zip", commit, "--", "native")
    with zipfile.ZipFile(io.BytesIO(archive)) as files:
        for item in files.infolist():
            if SOURCE.fullmatch(item.filename):
                if item.external_attr >> 28 == 0xA:  # Git symlink
                    raise ValueError("Unexpected native Git entry.")
                yield item.filename, files.read(item)


def publish(path, data):
    """Publish verified bytes without exposing partially written executables."""
    path.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.NamedTemporaryFile(dir=path.parent, delete=False) as tmp:
        tmp.write(data)
    try:
        os.replace(tmp.name, path)
    finally:
        Path(tmp.name).unlink(missing_ok=True)


def select_worker(source, release, source_hash, binary_hash):
    # Keep a per-release copy so restart and rollback never depend on a later build.
    selected = release / BIN
    if selected.exists():
        if selected.resolve() != selected or hashlib.sha256(selected.read_bytes()).hexdigest() != binary_hash:
            raise ValueError("Native release file changed.")
        return selected

    cache = source / CACHE
    if not cache.is_dir():
        return None  # Python-only installation, no opt-in native package.
    candidate = cache / f"{binary_hash}.exe"
    if candidate.resolve() != candidate or not candidate.is_file():
        raise ValueError("Missing prepared native artifact. Run native/prepare.py.")
    data = candidate.read_bytes()
    if hashlib.sha256(data).hexdigest() != binary_hash:
        raise ValueError("Native artifact digest mismatch.")
    meta = json.loads((release / "release.json").read_text())
    files = git_files(source, meta["commit"]) if meta["mode"] == "remote" else local_files(source)
    if digest(files) != source_hash:
        raise ValueError("Stale native artifact. Run native/prepare.py.")
    publish(selected, data)
    return selected


def handoff():
    """The frozen supervisor launches 'python -m nightwire run --config PATH'."""
    if not (os.name == "nt" and os.environ.get("NIGHTWIRE_CONTROL")
            and os.environ.get("NIGHTWIRE_SOURCE") and os.environ.get("NIGHTWIRE_RELEASE")
            and sys.argv[1:3] == ["run", "--config"] and len(sys.argv) == 4):
        return
    release = Path(__file__).resolve().parents[1]
    if not (release / "release.json").is_file():
        return
    from .native_build import BINARY_SHA256, SOURCE_SHA256

    source = Path(os.environ["NIGHTWIRE_SOURCE"]).resolve(strict=True)
    path = Path(sys.argv[3]).absolute()
    try:
        worker = select_worker(source, release, SOURCE_SHA256, BINARY_SHA256)
        if worker is None:
            return
        from . import config, private

        config.load(path)
        for item in (path.with_name("token"), path.with_name("sessions.sqlite")):
            if not private.is_private(item):
                raise ValueError("Unsafe or missing Nightwire state.")
        # Windows exec exits the original process. Wait explicitly so the legacy
        # job wrapper sees the worker's real maintenance, retry and failure codes.
        raise SystemExit(subprocess.call([str(worker), "--config", str(path)]))
    except Exception as exc:
        from . import diagnostics
        import logging

        diagnostics.install(path, "worker")
        logging.getLogger("nightwire.worker").error("Native startup failed (%s)", type(exc).__name__)
        raise SystemExit(1) from None
