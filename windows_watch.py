"""Windows scheduled-task entry point. Keep a failed supervisor recoverable."""

import logging
import subprocess
import sys
import time
from pathlib import Path

LOG = logging.getLogger("nightwire.watchdog")


def watch(command, stop, delays=(5, 15, 60)):
    failures = 0
    while True:
        started = time.monotonic()
        try:
            code = subprocess.run(command).returncode
        except OSError as exc:
            LOG.error("Supervisor launch failed (%s)", type(exc).__name__)
            code = 1
        if stop.exists() or code == 0:
            return 0
        if time.monotonic() - started >= 300:
            failures = 0
        if failures >= len(delays):
            LOG.error("Supervisor retry limit reached after exit %d", code)
            return 1
        delay = delays[failures]
        failures += 1
        LOG.warning("Supervisor exited (%d). Retry %d in %ds", code, failures, delay)
        for _ in range(delay):
            time.sleep(1)
            if stop.exists():
                return 0


if __name__ == "__main__":
    from nightwire import diagnostics

    launcher = Path(__file__).resolve().parent
    diagnostics.install(launcher.parent.parent / "config.toml", "watchdog")
    raise SystemExit(watch(
        [sys.executable, "-E", "-s", "-X", "utf8", str(launcher / "supervisor.py"), *sys.argv[1:]],
        launcher.parent / "stop",
    ))
