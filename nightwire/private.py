"""Private state and credential files. Validate the handle used for I/O."""

import os
import stat
from pathlib import Path

if os.name == "nt":
    from . import winfiles


def private_dir(path):
    path = Path(path).absolute()
    path.mkdir(mode=0o700, parents=True, exist_ok=True)
    if os.name == "nt":
        winfiles.directory(path, restrict=True)
    else:
        info = path.lstat()
        if not stat.S_ISDIR(info.st_mode) or info.st_uid != os.getuid():
            raise OSError("Unsafe directory")
        path.chmod(0o700)


def is_private(path):
    path = Path(path)
    try:
        if os.name == "nt":
            if path.is_dir():
                winfiles.directory(path.absolute())
            else:
                with open_read(path):
                    pass
            return True
        info = path.lstat()
        return info.st_uid == os.getuid() and not info.st_mode & 0o077
    except (OSError, ValueError):
        return False


def open_read(path, *, private=True):
    if os.name == "nt":
        fd = winfiles.open_fd(Path(path).absolute(), "r", private=private)
    else:
        fd = os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK)
        info = os.fstat(fd)
        if not stat.S_ISREG(info.st_mode) or (
            private and (info.st_uid != os.getuid() or info.st_mode & 0o077)
        ):
            os.close(fd)
            raise ValueError("Unsafe file permissions")
    return os.fdopen(fd, "rb")


def create(path):
    if os.name == "nt":
        fd = winfiles.open_fd(Path(path).absolute(), "x")
    else:
        fd = os.open(path, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
    return os.fdopen(fd, "w", encoding="utf-8")
