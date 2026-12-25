"""A Windows process tree owned by a single, non-inherited job handle."""

import asyncio
import subprocess
import sys
from contextlib import AbstractContextManager, suppress
from pathlib import Path
from uuid import uuid4

import win32api
import win32con
import win32event
import win32job


class Job(AbstractContextManager):
    def __init__(self):
        self.name = "Nightwire-" + uuid4().hex
        self.handle = win32job.CreateJobObject(None, self.name)
        level = win32job.JobObjectExtendedLimitInformation
        limits = win32job.QueryInformationJobObject(self.handle, level)
        limits["BasicLimitInformation"]["LimitFlags"] |= win32job.JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE
        win32job.SetInformationJobObject(self.handle, level, limits)

    def agent_command(self, args):
        # Prefer the Rust compatibility helper in a native build. Older
        # snapshots and Python-only installations retain the same job contract.
        source = Path(__file__).resolve()
        for binary in (
            source.with_name("nightwire-job.exe"),
            source.parents[1] / "native/target/release/nightwire-job.exe",
        ):
            if binary.is_file():
                return [str(binary), self.name, *args]
        return self.command(args)

    def command(self, args):
        # The frozen Python supervisor replaces argv[0] with python.exe.
        return [sys.executable, "-I", "-B", str(Path(__file__).resolve()), self.name, *args]

    async def stop(self):
        # Windows can report zero active job members before Codex releases
        # its session files. Wait for the process handles to signal instead.
        handles = []
        if self.handle is None:
            return
        access = win32con.SYNCHRONIZE | win32con.PROCESS_QUERY_LIMITED_INFORMATION
        with suppress(win32job.error):
            pids = win32job.QueryInformationJobObject(self.handle, win32job.JobObjectBasicProcessIdList)
            for pid in pids:
                # A process may have exited and its PID may already be reused.
                with suppress(win32api.error):
                    process = win32api.OpenProcess(access, False, pid)
                    if win32job.IsProcessInJob(process, self.handle):
                        handles.append(process)
        self.close()

        def wait():
            for process in handles:
                win32event.WaitForSingleObject(process, win32event.INFINITE)

        await asyncio.to_thread(wait)

    def close(self):
        if self.handle is not None:
            self.handle.Close()
            self.handle = None

    def __exit__(self, *exc):
        self.close()


if __name__ == "__main__":
    # Join before launching any user code. If the owner already died, opening
    # the job fails. After assignment only the owner should keep a handle.
    job = win32job.OpenJobObject(win32job.JOB_OBJECT_ASSIGN_PROCESS, False, sys.argv[1])
    win32job.AssignProcessToJobObject(job, win32api.GetCurrentProcess())
    job.Close()
    sys.exit(subprocess.call(sys.argv[2:]))
