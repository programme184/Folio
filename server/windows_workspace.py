"""Windows workspace I/O. Pin each ancestor against rename and reject reparse points."""
import ctypes
from ctypes import wintypes as w
import errno
import msvcrt
import os
from pathlib import Path, PureWindowsPath
import re
import stat as mode

kernel = ctypes.WinDLL("kernel32", use_last_error=True)
_create = kernel.CreateFileW
_create.argtypes = [w.LPCWSTR, w.DWORD, w.DWORD, w.LPVOID, w.DWORD, w.DWORD, w.HANDLE]
_create.restype = w.HANDLE
_close = kernel.CloseHandle
_close.argtypes = [w.HANDLE]
_replace = kernel.ReplaceFileW
_replace.argtypes = [w.LPCWSTR, w.LPCWSTR, w.LPCWSTR, w.DWORD, w.LPVOID, w.LPVOID]
DIRECTORY = 0x10000000


def invalid(name):
    return (not name or name.endswith((" ", ".")) or re.search(r'[<>:"/\\|?*\x00-\x1f]', name)
            or PureWindowsPath(name).is_reserved())


def _path(name, parent):
    if parent is None:
        return Path(name)
    if invalid(name):
        raise PermissionError(errno.EACCES, "Invalid Windows component", name)
    return parent.path / name


def _open(path, directory, *, private=False, writable=False):
    # OPEN_EXISTING, FILE_FLAG_OPEN_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS.
    access = (0x20080 if private else 0x80) if directory else 0x80000000
    if writable:
        access |= 0x40000000
    handle = _create(str(path), access,
                     1 if directory else 7, None, 3, 0x02200000, None)
    if handle == w.HANDLE(-1).value:
        raise ctypes.WinError(ctypes.get_last_error())
    try:
        fd = msvcrt.open_osfhandle(handle, (os.O_RDWR if writable else os.O_RDONLY) | os.O_BINARY)
    except BaseException:
        _close(handle)
        raise
    try:
        info = os.fstat(fd)
        if info.st_file_attributes & mode.FILE_ATTRIBUTE_REPARSE_POINT:
            raise OSError(errno.ELOOP, "Blocked reparse point", str(path))
        if directory != mode.S_ISDIR(info.st_mode):
            raise NotADirectoryError(errno.ENOTDIR, "Incorrect path type", str(path))
        return fd
    except BaseException:
        os.close(fd)
        raise


class Directory(int):
    def __new__(cls, path, *, private=False):
        if not re.fullmatch("[A-Za-z]:", path.drive) or not path.is_absolute():
            raise PermissionError(errno.EACCES, "Expected a local drive")
        handles = []
        current = Path(path.anchor)
        try:
            handles.append(_open(current, True))
            for part in path.parts[1:]:
                if invalid(part):
                    raise PermissionError(errno.EACCES, "Invalid Windows component", part)
                current /= part
                handles.append(_open(current, True, private=private and current == path))
            value = int.__new__(cls, handles[-1])
            value.path = current
            value.handles = handles
            return value
        except BaseException:
            for fd in reversed(handles):
                os.close(fd)
            raise


def open(name, flags, permissions=0o600, *, dir_fd=None):
    path = _path(name, dir_fd)
    if flags & DIRECTORY:
        return Directory(path)
    if flags & os.O_CREAT and flags & os.O_EXCL:
        return os.open(path, flags | os.O_BINARY, permissions)
    return _open(path, False, writable=bool(flags & os.O_RDWR))


def close(fd):
    if isinstance(fd, Directory):
        while fd.handles:
            os.close(fd.handles.pop())
    else:
        os.close(fd)


def fsync(fd):
    if not isinstance(fd, Directory):
        os.fsync(fd)


def scandir(fd):
    return os.scandir(fd.path)


def listdir(fd):
    return os.listdir(fd.path)


def stat(name, *, dir_fd, follow_symlinks=False):
    path = _path(name, dir_fd)
    info = os.lstat(path)
    if info.st_file_attributes & mode.FILE_ATTRIBUTE_REPARSE_POINT:
        raise PermissionError(errno.EACCES, "Blocked reparse point", str(path))
    return info


def mkdir(name, permissions, *, dir_fd):
    os.mkdir(_path(name, dir_fd))


def unlink(name, *, dir_fd):
    os.unlink(_path(name, dir_fd))


def rmdir(name, *, dir_fd):
    os.rmdir(_path(name, dir_fd))


def replace(src, dst, *, src_dir_fd, dst_dir_fd):
    # Preserve destination security descriptors and alternate data streams.
    if not _replace(str(_path(dst, dst_dir_fd)), str(_path(src, src_dir_fd)), None, 0, None, None):
        raise ctypes.WinError(ctypes.get_last_error())


def rename(src_fd, src, dst_fd, dst, flags):
    try:
        os.rename(_path(os.fsdecode(src), src_fd), _path(os.fsdecode(dst), dst_fd))
        return 0
    except OSError as exc:
        ctypes.set_errno(exc.errno or errno.EIO)
        return -1




api = ctypes.WinDLL("advapi32", use_last_error=True)
ptr = ctypes.c_void_p


def _token_user():
    token = ctypes.create_string_buffer(512)
    needed = w.DWORD()
    # TOKEN_USER with the current process token pseudo-handle.
    if not api.GetTokenInformation(w.HANDLE(-4), 1, token, len(token), ctypes.byref(needed)):
        raise ctypes.WinError(ctypes.get_last_error())
    return ptr.from_buffer(token)


def create_private_directory(path):
    """Create with a protected ACL in one step. Never rewrite an existing ACL."""
    class SecurityAttributes(ctypes.Structure):
        _fields_ = [("size", w.DWORD), ("descriptor", ptr), ("inherit", w.BOOL)]

    path.parent.mkdir(parents=True, exist_ok=True)
    sid = w.LPWSTR()
    if not api.ConvertSidToStringSidW(_token_user(), ctypes.byref(sid)):
        raise ctypes.WinError(ctypes.get_last_error())
    try:
        policy = f"D:P(A;OICI;FA;;;{sid.value})(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)"
    finally:
        kernel.LocalFree(sid)
    descriptor = ptr()
    if not api.ConvertStringSecurityDescriptorToSecurityDescriptorW(policy, 1, ctypes.byref(descriptor), None):
        raise ctypes.WinError(ctypes.get_last_error())
    try:
        attrs = SecurityAttributes(ctypes.sizeof(SecurityAttributes), descriptor, False)
        if not kernel.CreateDirectoryW(str(path), ctypes.byref(attrs)):
            error = ctypes.get_last_error()
            if error != 183:  # ERROR_ALREADY_EXISTS
                raise ctypes.WinError(error)
    finally:
        kernel.LocalFree(descriptor)
    check_private_directory(path)


def require_private(fd):
    """Accept only a user-owned object accessible to this user, SYSTEM and administrators."""
    user = _token_user()
    owner, acl, descriptor = ptr(), ptr(), ptr()
    result = api.GetSecurityInfo(w.HANDLE(msvcrt.get_osfhandle(fd)), 1, 5, ctypes.byref(owner),
                                 None, ctypes.byref(acl), None, ctypes.byref(descriptor))
    if result:
        raise ctypes.WinError(result)
    try:
        if not owner or not acl or not api.EqualSid(owner, user):
            raise PermissionError(errno.EACCES, "Expected a private user-owned object")
        count = w.WORD.from_address(acl.value + 4).value
        for index in range(count):
            ace = ptr()
            if not api.GetAce(acl, index, ctypes.byref(ace)):
                raise ctypes.WinError(ctypes.get_last_error())
            kind = w.BYTE.from_address(ace.value).value
            if kind == 1:  # ACCESS_DENIED_ACE
                continue
            if kind != 0:
                raise PermissionError(errno.EACCES, "Unsupported access rule")
            sid = ptr(ace.value + 8)
            # Python's Windows mkdir(0700) grants OWNER RIGHTS (S-1-3-4).
            # The descriptor owner was already verified against TokenUser.
            owner_rights = bytes.fromhex("01 01 00 00 00 00 00 03 04 00 00 00")
            if not (api.EqualSid(sid, owner_rights) or api.EqualSid(sid, user) or api.IsWellKnownSid(sid, 22) or api.IsWellKnownSid(sid, 26)):
                raise PermissionError(errno.EACCES, "Unexpected access to a private object")
    finally:
        kernel.LocalFree(descriptor)


def check_private_directory(path):
    directory = Directory(path, private=True)
    try:
        require_private(directory)
    finally:
        close(directory)


def open_private(path):
    directory = Directory(path.parent, private=True)
    try:
        require_private(directory)
        fd = open(path.name, os.O_RDONLY, dir_fd=directory)
        try:
            require_private(fd)
            return fd
        except BaseException:
            close(fd)
            raise
    finally:
        close(directory)


def private_file(path, *, exclusive=False):
    """Open a single-link file under a pinned, private ACL without truncating it."""
    parent = Directory(path.parent, private=True)
    try:
        require_private(parent)
        target = _path(path.name, parent)
        try:
            fd = os.open(target, os.O_RDWR | os.O_CREAT | os.O_EXCL | os.O_BINARY, 0o600)
        except FileExistsError:
            if exclusive:
                raise
            fd = _open(target, False, writable=True)
        try:
            require_private(fd)
            if os.fstat(fd).st_nlink != 1:
                raise PermissionError(errno.EACCES, "Private file must have exactly one link")
            return fd
        except BaseException:
            os.close(fd)
            raise
    finally:
        close(parent)


class FileLocks:
    """Exclusive, non-blocking locks on byte zero of Team Hub lease files."""
    LOCK_EX, LOCK_NB, LOCK_UN = 1, 2, 4

    @classmethod
    def flock(cls, fd, operation):
        if operation not in (cls.LOCK_UN, cls.LOCK_EX | cls.LOCK_NB):
            raise ValueError("Unsupported Windows lock mode")
        os.lseek(fd, 0, os.SEEK_SET)
        try:
            msvcrt.locking(fd, msvcrt.LK_UNLCK if operation == cls.LOCK_UN else msvcrt.LK_NBLCK, 1)
        except OSError as exc:
            if operation != cls.LOCK_UN and exc.errno in (errno.EACCES, errno.EAGAIN):
                raise BlockingIOError(errno.EAGAIN, "Lease is held") from exc
            raise
