"""Compare wrapper overhead using a local synthetic child. No bot login."""

import statistics
import subprocess
import sys
import time
from pathlib import Path

import psutil

root = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(root))

from nightwire import winjob


def measure(rust):
    with winjob.Job() as job:
        args = [sys.executable, "-c", 'print("ready", flush=True); input()']
        if rust:
            binary = root / "native/target/release/nightwire-job.exe"
            command = [str(binary), job.name, *args]
        else:
            command = job.command(args)
        start = time.perf_counter()
        with subprocess.Popen(command, stdin=subprocess.PIPE, stdout=subprocess.PIPE) as proc:
            if proc.stdout.readline().strip() != b"ready":
                raise RuntimeError("Child failed during startup")
            elapsed = time.perf_counter() - start
            helpers = [psutil.Process(proc.pid)]
            # On Windows the venv launcher stays alive above the actual interpreter.
            if not rust and sys.prefix != sys.base_prefix:
                helpers.extend(helpers[0].children())
            memory = [helper.memory_info() for helper in helpers]
            proc.communicate(b"\n", timeout=10)
            return (
                sum(info.private for info in memory) / 2**20,
                sum(info.rss for info in memory) / 2**20,
                elapsed * 1000,
            )


if __name__ == "__main__":
    print("Median of five launches, memory excludes the synthetic child")
    for native in (False, True):
        samples = [measure(native) for _ in range(5)]
        private, rss, ms = map(statistics.median, zip(*samples))
        print(f"{'Rust' if native else 'Python'}: private {private:.2f} MiB, "
              f"RSS {rss:.2f} MiB, time to ready {ms:.2f} ms")
