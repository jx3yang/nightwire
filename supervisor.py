"""Independent launcher. Only the child imports the bot or Discord."""

import argparse
import hashlib
import json
import logging
import os
import re
import shutil
import signal
import subprocess
import tempfile
import time
from contextlib import ExitStack
from pathlib import Path

from nightwire import diagnostics
from releases import BuildError, build, child, interpreter

LOG = logging.getLogger("nightwire.supervisor")
MAINTENANCE = 75
OFFLINE = 76
ACTIONS = ("restart", "local", "update", "rollback")


def lock_file(file):
    if os.name == "nt":
        import msvcrt

        file.seek(0)
        msvcrt.locking(file.fileno(), msvcrt.LK_NBLCK, 1)
    else:
        import fcntl

        fcntl.flock(file, fcntl.LOCK_EX | fcntl.LOCK_NB)


def request_from(control):
    """Allow only the closed set of actions and destination identifiers."""
    try:
        raw = json.loads((control / "request.json").read_text())
        if not isinstance(raw, dict) or raw.get("action") not in ACTIONS:
            return None
        keys = ("guild_id", "owner_id", "channel_id")
        if not all(type(raw.get(k)) is int and 0 < raw[k] < 2**64 for k in keys):
            return None
        return {key: raw[key] for key in ("action", *keys)}
    except (OSError, ValueError):
        return None


def remove_readonly(function, path, error):
    # Windows chmod(0400) sets FILE_ATTRIBUTE_READONLY on sealed source files.
    item = Path(path)
    if (os.name != "nt" or not isinstance(error[1], PermissionError)
            or function not in (os.unlink, os.remove)
            or item.resolve() != item or not item.is_file() or item.stat().st_nlink != 1):
        raise error[1]
    item.chmod(0o600)
    function(path)


def stop_child(proc, timeout=15):
    if proc.poll() is None:
        proc.terminate()
        try:
            proc.wait(timeout=timeout)
        except subprocess.TimeoutExpired:
            proc.kill()
            proc.wait()


class Supervisor:
    def __init__(
        self,
        source,
        config,
        *,
        builder=build,
        startup=90,
        probation=3,
        interval=0.2,
        max_failures=5,
        backoff=1,
    ):
        self.source = source.resolve()
        self.config = config.absolute()
        self.runtime = self.config.parent.resolve() / "runtime"
        self.releases = self.runtime / "releases"
        self.stop = self.runtime / "stop"
        self.state = self.runtime / "state.json"
        self.builder = builder
        self.startup = startup
        self.probation = probation
        self.interval = interval
        self.max_failures = max_failures
        self.backoff = backoff
        self.current = None
        self.previous = None
        self.pending = None
        self.lock = None
        self.history = {}

    def validate(self, name):
        if not isinstance(name, str) or not name or Path(name).name != name or name in (".", ".."):
            raise ValueError("Invalid release identifier")
        directory = self.releases / name
        if (
            directory.resolve() != directory
            or not (directory / "nightwire" / "__main__.py").is_file()
            or not os.access(interpreter(directory), os.X_OK)
        ):
            raise ValueError("Release files missing or invalid")
        return name

    def save(self):
        data = dict(
            current=self.current, previous=self.previous, pending=self.pending, history=self.history
        )
        tmp = self.state.with_suffix(".tmp")
        with tmp.open("w") as f:
            json.dump(data, f)
            f.flush()
            os.fsync(f.fileno())
        os.replace(tmp, self.state)

    def load(self):
        if not self.state.exists():
            return
        data = json.loads(self.state.read_text())
        self.current = data["current"]
        self.previous = data["previous"]
        self.pending = data.get("pending")
        self.history = data.get("history", {})
        if self.current:
            try:
                self.validate(self.current)
            except ValueError:
                self.current = self.validate(self.previous)
                self.previous = None
                self.pending = {"action": "recovery", "outcome": "rollback"}
                self.save()

    def prepare(self, request):
        """Never move current until the replacement actually connects."""
        action = request["action"]
        if "owner_id" in request:
            self.pending = {
                **request,
                "outcome": "failed",
                "reason": "Maintenance was interrupted.",
            }
            self.save()
        try:
            if action == "rollback":
                target = self.validate(self.previous)
            elif action in ("local", "update"):
                path = self.builder(
                    self.source, self.releases, "remote" if action == "update" else "local"
                )
                if path.parent != self.releases:
                    raise ValueError("Candidate is outside the releases directory")
                target = self.validate(path.name)
            else:
                target = self.validate(self.current)
        except Exception as exc:
            detail = str(exc) if isinstance(exc, BuildError) else type(exc).__name__
            LOG.error("Could not prepare %s (%s)", action, detail)
            if self.current is None:
                raise
            reason = (
                "No usable previous release."
                if action == "rollback"
                else "Release preparation or tests failed. Kept the current release."
            )
            if isinstance(exc, BuildError):
                reason = detail
            self.pending = {**request, "outcome": "failed", "reason": reason}
            self.save()
            return self.current, self.pending
        return target, {**request, "outcome": "success"} if "owner_id" in request else None

    def fingerprint(self, name):
        """Only prune our own unchanged release directories, never arbitrary paths."""
        if not re.fullmatch(r"(?:local|remote)-[0-9a-f]{10}-[0-9a-f]{12}-[0-9a-f]{6}", name):
            return None
        root = self.releases / name
        marker = root / "release.json"
        try:
            if root.resolve(strict=True) != root or marker.is_symlink() or not marker.is_file():
                return None
            info = root.stat()
            return [info.st_dev, info.st_ino, hashlib.sha256(marker.read_bytes()).hexdigest()]
        except (RuntimeError, OSError):
            return None

    def remember(self, target):
        # History order is activation order, not creation time (rollback changes it).
        if identity := self.fingerprint(target):
            self.history.pop(target, None)
            self.history[target] = identity
        keep = {self.current, self.previous, *list(self.history)[-3:]}
        for name in list(self.history):
            if name in keep:
                continue
            identity = self.history.pop(name)
            if (
                identity
                and identity == self.fingerprint(name)
                and (os.name == "nt" or shutil.rmtree.avoids_symlink_attacks)
            ):
                try:
                    shutil.rmtree(self.releases / name, onerror=remove_readonly)
                except OSError:
                    LOG.warning("Could not prune stale release %s", name)

    def activate(self, target, notice):
        if self.current != target:
            self.previous, self.current = self.current, target
        self.pending = notice
        self.remember(target)
        self.save()
        LOG.info("Release %s ready", target)

    def boot(self, target, notice):
        with tempfile.TemporaryDirectory(prefix="boot-", dir=self.runtime) as tmp, ExitStack() as stack:
            control = Path(tmp)
            if notice:
                (control / "notice.json").write_text(json.dumps(notice))
            prior = self.previous if target == self.current else self.current
            env = {
                k: v
                for k, v in os.environ.items()
                if not k.startswith(("NIGHTWIRE_", "PYTHON")) and k != "VIRTUAL_ENV"
            }
            env.update(
                NIGHTWIRE_CONTROL=tmp,
                NIGHTWIRE_SOURCE=str(self.source),
                NIGHTWIRE_RELEASE=target,
                PYTHONDONTWRITEBYTECODE="1",
                PYTHONNOUSERSITE="1",
                PYTHONUTF8="1",
            )
            if prior:
                env["NIGHTWIRE_PREVIOUS"] = prior
            if self.current and target != self.current:
                env["NIGHTWIRE_TRIAL"] = "1"
            directory = self.releases / target
            args = [
                str(interpreter(directory)),
                "-m",
                "nightwire",
                "run",
                "--config",
                str(self.config),
            ]
            LOG.info("Starting release %s", target)
            try:
                proc = stack.enter_context(
                    child(args, cwd=directory, env=env, lock=self.lock)
                )
            except OSError:
                LOG.error("Could not launch release %s", target)
                return False, 1, None, 0
            started = time.monotonic()
            ready = None
            healthy = False
            try:
                while True:
                    if self.stop.exists():
                        return healthy, 0, None, 0
                    now = time.monotonic()
                    if ready is None:
                        if (control / "ready").is_file():
                            ready = now
                        elif now - started >= self.startup:
                            LOG.error("Release %s exceeded its startup timeout", target)
                            code = OFFLINE if (control / "disconnected").exists() else 1
                            return False, code, None, 0
                    code = proc.poll()
                    # Keep maintenance details across crashes until Discord delivery
                    # succeeds and the worker removes the notice.
                    if healthy and self.pending and not (control / "notice.json").exists():
                        self.pending = None
                        self.save()
                    if code is not None:
                        LOG.log(
                            logging.INFO if code in (0, MAINTENANCE) else logging.WARNING,
                            "Worker exit %d (negative indicates signal), ready=%s",
                            code,
                            healthy,
                        )
                        request = request_from(control) if code == MAINTENANCE and healthy else None
                        return healthy, code, request, now - ready if ready else 0
                    if not healthy and ready is not None and now - ready >= self.probation:
                        self.activate(target, notice)
                        (control / "accepted").touch()
                        healthy = True
                    time.sleep(min(1.0, self.interval * 5) if healthy else self.interval)
            finally:
                if os.name == "nt" and proc.poll() is None:
                    (control / "stop").touch()
                    try:
                        proc.wait(timeout=15 if healthy else 1)
                    except subprocess.TimeoutExpired:
                        pass
                stop_child(proc)

    def pause(self, delay):
        end = time.monotonic() + delay
        while not self.stop.exists() and (remaining := end - time.monotonic()) > 0:
            time.sleep(min(1, remaining))

    def run(self, refresh=False):
        if os.name == "nt":
            from nightwire.private import private_dir

            private_dir(self.runtime)
        self.releases.mkdir(mode=0o700, parents=True, exist_ok=True)
        with (self.runtime / "supervisor.lock").open("a") as self.lock:
            try:
                lock_file(self.lock)
            except (BlockingIOError, PermissionError):
                LOG.error("Another Nightwire supervisor or worker holds this configuration.")
                return 1
            self.stop.unlink(missing_ok=True)
            self.load()
            if refresh or not self.current:
                target, notice = self.prepare({"action": "local"})
            else:
                target, notice = self.current, self.pending
            failures = 0
            offline_attempts = 0
            trial_retries = 0
            fallback_attempted = False
            while True:
                if self.stop.exists():
                    return 0
                healthy, code, request, uptime = self.boot(target, notice)
                if self.stop.exists():
                    return 0
                if code == OFFLINE and not healthy and self.current and target != self.current:
                    if trial_retries < 1:
                        trial_retries += 1
                        LOG.warning(
                            "Discord offline during trial. Retrying the same tested release."
                        )
                        self.pause(min(10, self.backoff * 3))
                        continue
                elif code == OFFLINE:
                    # Outages are not evidence of a broken build. Keep the known-good
                    # release and do not spend the crash budget waiting for Wi-Fi.
                    delay = min(60, self.backoff * 2 ** min(offline_attempts, 8))
                    offline_attempts += 1
                    LOG.warning("Discord offline. Retrying in %s seconds.", delay)
                    if healthy:
                        notice = self.pending
                    self.pause(delay)
                    continue
                offline_attempts = 0
                trial_retries = 0
                if request:
                    failures = 0
                    fallback_attempted = False
                    target, notice = self.prepare(request)
                    continue
                if healthy and code == 0:
                    return 0
                if not healthy and self.current and target != self.current:
                    LOG.error(
                        "Candidate %s did not become healthy. Restoring %s", target, self.current
                    )
                    reason = "Replacement failed startup checks."
                    try:
                        info = json.loads((self.runtime / "last-trial.json").read_text())
                        if info.get("release") == target and info.get("phase") in (
                            "login",
                            "command sync",
                            "gateway",
                            "database",
                            "private channel",
                            "bot permissions",
                            "supervisor acceptance",
                            "queue recovery",
                        ):
                            reason = f"Replacement stopped during {info['phase']}."
                            failure = info.get("failure")
                            if isinstance(failure, str) and re.fullmatch(
                                r"HTTP [0-9]{3}|login rejected|connection unavailable|check failed|startup error",
                                failure,
                            ):
                                reason += f" ({failure})"
                    except (OSError, ValueError, AttributeError):
                        pass
                    if code == OFFLINE:
                        reason += " Discord connection retries exhausted."
                    notice = {
                        **(notice or {"action": "recovery"}),
                        "outcome": "rollback",
                        "reason": reason,
                    }
                    target = self.current
                    self.pending = notice
                    self.save()
                    continue
                failures = 1 if uptime >= 60 else failures + 1
                if failures >= self.max_failures:
                    LOG.error("Stopping after %d consecutive failures", failures)
                    return 1
                if failures >= 2 and self.previous and not fallback_attempted:
                    fallback_attempted = True
                    try:
                        target = self.validate(self.previous)
                    except ValueError:
                        LOG.warning("Previous release cannot be loaded")
                    else:
                        LOG.error("Repeated early failures. Trying previous release %s", target)
                        notice = {
                            "action": "recovery",
                            "outcome": "rollback",
                            "reason": "The worker failed repeatedly during startup.",
                        }
                        self.pending = notice
                        self.save()
                        continue
                if healthy:
                    notice = self.pending
                if not notice:
                    notice = {"action": "recovery", "outcome": "success"}
                LOG.warning("Worker exited (%d). Retrying after failure %d", code, failures)
                self.pause(min(30, self.backoff * 2 ** (failures - 1)))


def main():
    os.umask(0o077)
    if os.name == "nt":
        from nightwire.paths import home

        default = home() / "config.toml"
    else:
        default = Path.home() / ".config/nightwire/config.toml"
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--config", type=Path, default=default
    )
    parser.add_argument(
        "--source", type=Path, default=Path(__file__).parent, help="Development checkout"
    )
    parser.add_argument("--refresh", action="store_true", help="Stage the local checkout on launch")
    args = parser.parse_args()
    logging.basicConfig(level=logging.INFO, format="%(levelname)s %(name)s %(message)s")

    diagnostics.install(args.config.expanduser(), "supervisor")
    LOG.info("Supervisor starting")

    def shutdown(signum, frame):
        signal.signal(signal.SIGTERM, signal.SIG_IGN)
        signal.signal(signal.SIGINT, signal.SIG_IGN)
        raise KeyboardInterrupt

    signal.signal(signal.SIGTERM, shutdown)
    signal.signal(signal.SIGINT, shutdown)
    try:
        return Supervisor(args.source.expanduser(), args.config.expanduser(), builder=build).run(
            args.refresh
        )
    except KeyboardInterrupt:
        LOG.info("Supervisor stopped by signal")
        return 0
    except Exception as exc:
        LOG.error(
            "Supervisor failed (%s). Check the release files and configuration.",
            type(exc).__name__,
            extra={"failure": exc},
        )
        return 1


if __name__ == "__main__":
    raise SystemExit(main())
