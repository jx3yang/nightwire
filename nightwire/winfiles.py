"""Windows file handles for secrets, diagnostic logs and Discord exports."""

import ctypes
import msvcrt
import os
from contextlib import contextmanager
from functools import cache
from pathlib import Path

import ntsecuritycon
import pywintypes
import win32api
import win32con as c
import win32file
import win32security as security


@cache
def _user():
    token = security.OpenProcessToken(win32api.GetCurrentProcess(), c.TOKEN_QUERY)
    return security.GetTokenInformation(token, security.TokenUser)[0]


def _acl(handle, restrict):
    flags = security.OWNER_SECURITY_INFORMATION | security.DACL_SECURITY_INFORMATION
    sd = security.GetSecurityInfo(handle, security.SE_FILE_OBJECT, flags)
    if sd.GetSecurityDescriptorOwner() != _user():
        raise PermissionError("Unexpected file owner")
    if restrict:
        acl = security.ACL()
        acl.AddAccessAllowedAceEx(
            security.ACL_REVISION, c.OBJECT_INHERIT_ACE | c.CONTAINER_INHERIT_ACE,
            ntsecuritycon.FILE_ALL_ACCESS, _user()
        )
        security.SetSecurityInfo(
            handle, security.SE_FILE_OBJECT,
            security.DACL_SECURITY_INFORMATION | security.PROTECTED_DACL_SECURITY_INFORMATION,
            None, None, acl, None
        )
        return
    acl = sd.GetSecurityDescriptorDacl()
    if acl is None:
        raise ValueError("Missing private ACL")
    for i in range(acl.GetAceCount()):
        ace = acl.GetAce(i)
        kind, sid = ace[0][0], ace[-1]
        if kind == security.ACCESS_DENIED_ACE_TYPE:
            continue
        # Standard per-user profile grants to SYSTEM, Administrators and OWNER RIGHTS.
        if kind != security.ACCESS_ALLOWED_ACE_TYPE or (
            sid != _user() and security.ConvertSidToStringSid(sid)
            not in {"S-1-5-18", "S-1-5-32-544", "S-1-3-4"}
        ):
            raise ValueError("File is accessible by another account")


def supported_path(path):
    # Reject device namespaces and avoid waking Linux distributions.
    server = path.drive.split("\\")[2] if path.drive.startswith("\\\\") else ""
    return server.lower().rstrip(" ") not in {".", "?", "wsl$", "wsl.localhost", "wsl.localhost."}


@contextmanager
def _handle(path, access, disposition, *, folder=False):
    if not path.is_absolute() or not path.name or not supported_path(path):
        raise OSError("Expected a filesystem path")
    for part in path.parts[1:]:
        reserved = os.path.isreserved(part) if hasattr(os.path, "isreserved") else Path(part).is_reserved()
        if part.endswith((" ", ".")) or ":" in part or reserved:
            raise OSError("Unsafe path component")
    for parent in reversed(path.parents):
        if parent.name and parent.lstat().st_file_attributes & c.FILE_ATTRIBUTE_REPARSE_POINT:
            raise OSError("Redirected directory")
    flags = win32file.FILE_FLAG_OPEN_REPARSE_POINT
    if folder:
        flags |= c.FILE_FLAG_BACKUP_SEMANTICS
    try:
        handle = win32file.CreateFile(
            str(path), access, c.FILE_SHARE_READ | c.FILE_SHARE_WRITE,
            None, disposition, flags, None
        )
        try:
            # Check the resolved name on the open handle, catching parent swaps
            # between lstat and CreateFile as well as redirects via short names.
            final = win32file.GetFinalPathNameByHandle(handle, 0)
            final = final.replace("\\\\?\\UNC\\", "\\\\", 1).removeprefix("\\\\?\\")
            info = win32file.GetFileInformationByHandle(handle)
            if (Path(final) != path
                    or info[0] & c.FILE_ATTRIBUTE_REPARSE_POINT
                    or bool(info[0] & c.FILE_ATTRIBUTE_DIRECTORY) != folder
                    or win32file.GetFileType(handle) != c.FILE_TYPE_DISK
                    or (not folder and info[7] != 1)):
                raise OSError("Unsafe file")
            yield handle
        finally:
            handle.Close()
    except pywintypes.error as exc:
        raise ctypes.WinError(exc.winerror) from None


def directory(path, *, restrict=False):
    access = c.READ_CONTROL | (c.WRITE_DAC if restrict else 0)
    with _handle(path, access, c.OPEN_EXISTING, folder=True) as handle:
        _acl(handle, restrict)


def open_fd(path, mode, *, private=True):
    disposition = {"r": c.OPEN_EXISTING, "x": c.CREATE_NEW, "a": c.OPEN_ALWAYS}[mode]
    write = mode != "r"
    access = c.GENERIC_WRITE | c.WRITE_DAC if write else c.GENERIC_READ
    with _handle(path, access, disposition) as handle:
        if private:
            _acl(handle, write)
        flags = os.O_BINARY | (os.O_WRONLY if write else os.O_RDONLY)
        if mode == "a":
            flags |= os.O_APPEND
        fd = msvcrt.open_osfhandle(int(handle), flags)
        handle.Detach()
        return fd


def changed(stream):
    try:
        handle = msvcrt.get_osfhandle(stream.fileno())
        return win32file.GetFileInformationByHandleEx(handle, win32file.FileBasicInfo)["ChangeTime"]
    except pywintypes.error as exc:
        raise ctypes.WinError(exc.winerror) from None
