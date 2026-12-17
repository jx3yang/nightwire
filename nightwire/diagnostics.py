"""Private, bounded runtime logs shared with the standalone launcher."""

import logging
import os
import re
import stat
import sys
import time
import traceback
from logging.handlers import RotatingFileHandler
from pathlib import Path

# Library messages can contain webhook URLs, session IDs, request bodies or
# repr(task). Retain the event and call site without copying the payload.
EVENTS = {
    "heartbeat blocked": "Gateway heartbeat blocked",
    "stopped responding": "Gateway stopped responding",
    "successfully RESUMED": "Gateway session resumed",
    "session has been invalidated": "Gateway session invalidated",
    "connected to Gateway": "Gateway connected",
    "rate limited": "HTTP rate limited",
    "reconnect": "Reconnecting",
    "Task exception was never retrieved": "Unhandled task exception",
    "unclosed": "Unclosed resource",
}


def diagnostic(record):
    if record.name.startswith("nightwire."):
        # Nightwire log sites use fixed messages and safe diagnostic fields.
        message = record.getMessage()
    else:
        template = record.msg if isinstance(record.msg, str) else ""
        message = next((label for key, label in EVENTS.items() if key in template), "Library event")
        message += f" ({record.module}:{record.lineno})"
        if "heartbeat blocked" in template and isinstance(record.args, tuple):
            if record.args and isinstance(record.args[-1], int):
                message += f" {record.args[-1]}s"
            # discord.py embeds a formatted stack in the template. Drop source and paths.
            frames = re.findall(r'File "([^"\n]+\.py)", line (\d+), in (\w+)', template)
            for file, line, func in frames[-12:]:
                message += f" <- {Path(file).name}:{line} {func}"
    exc = record.exc_info[1] if record.exc_info else getattr(record, "failure", None)
    if isinstance(exc, BaseException):
        tb = exc.__traceback__
        message += f" | {type(exc).__name__}"
        for key in ("status", "code", "errno"):
            value = getattr(exc, key, None)
            if isinstance(value, int):
                message += f" {key}={value}"
        for frame, line in list(traceback.walk_tb(tb))[-12:]:
            code = frame.f_code
            message += f" <- {Path(code.co_filename).name}:{line} {code.co_name}"
    return " ".join(message.splitlines())[:2048]


class PrivateLog(RotatingFileHandler):
    warned = False

    def _open(self):
        def opener(path, flags):
            fd = os.open(path, flags | os.O_NOFOLLOW | os.O_NONBLOCK, 0o600)
            try:
                info = os.fstat(fd)
                if (
                    not stat.S_ISREG(info.st_mode)
                    or info.st_nlink != 1
                    or info.st_uid != os.getuid()
                ):
                    raise OSError("Unsafe log file")
                os.fchmod(fd, 0o600)
                return fd
            except BaseException:
                os.close(fd)
                raise

        return open(self.baseFilename, "a", encoding="utf-8", opener=opener)

    def format(self, record):
        stamp = time.strftime("%Y-%m-%dT%H:%M:%S", time.gmtime(record.created))
        return f"{stamp}.{int(record.msecs):03}Z {record.process} {record.levelname} {record.name} {diagnostic(record)}"

    def handleError(self, record):
        # Never let a full disk recursively log the original record or its args.
        if not self.warned:
            self.warned = True
            print("WARNING Nightwire could not write its diagnostic log.", file=sys.stderr)


def install(config, role):
    directory = config.absolute().parent / "logs"
    try:
        directory.mkdir(mode=0o700, parents=True, exist_ok=True)
        info = directory.lstat()
        if not stat.S_ISDIR(info.st_mode) or info.st_uid != os.getuid():
            raise OSError("Unsafe log directory")
        directory.chmod(0o700)
        handler = PrivateLog(directory / f"{role}.log", maxBytes=5 * 1024 * 1024, backupCount=4)
    except OSError:
        logging.warning("Private diagnostic log unavailable. Continuing with console logging.")
        return None
    handler.setLevel(logging.INFO)
    logging.getLogger().addHandler(handler)
    return handler
