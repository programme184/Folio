"""Per-chat Windows pseudoconsoles. WebSocket clients can detach and reconnect."""
import asyncio
import codecs
import ctypes
from ctypes import wintypes
import os
from pathlib import Path
import subprocess
import threading

from fastapi import HTTPException

try:
    from winpty import PTY, Backend, WinptyError
except ImportError:
    PTY = None

HISTORY = 512 * 1024
kernel = ctypes.WinDLL("kernel32", use_last_error=True)
kernel.OpenProcess.restype = wintypes.HANDLE
kernel.TerminateProcess.argtypes = (wintypes.HANDLE, wintypes.UINT)
kernel.CloseHandle.argtypes = (wintypes.HANDLE,)
kernel.WaitForSingleObject.argtypes = (wintypes.HANDLE, wintypes.DWORD)
sessions = {}


class Console:
    def __init__(self, cwd, host, cols, rows, env):
        if PTY is None:
            raise HTTPException(503, "Reinstall Folio to restore Windows terminal support.")
        system = Path(os.environ["SystemRoot"]) / "System32"
        program = system / ("OpenSSH/ssh.exe" if host else "WindowsPowerShell/v1.0/powershell.exe")
        args = ["-t", host] if host else ["-NoLogo", "-NoProfile"]
        if not program.is_file():
            raise HTTPException(503, f"{program.name} is not installed.")
        self.command = program.name
        self.cols, self.rows = cols, rows
        self.buffer = b""
        self.offset = 0
        self.lock = threading.Lock()
        self.done = False
        self.pty = PTY(cols, rows, backend=Backend.ConPTY)
        block = "\0".join(f"{k}={v}" for k,v in sorted(env.items())) + "\0"
        self.pty.spawn(str(program), cmdline=" " + subprocess.list2cmdline(args), cwd=cwd, env=block)
        self.handle = kernel.OpenProcess(0x00100001, False, self.pty.pid)
        if not self.handle:
            raise ctypes.WinError(ctypes.get_last_error())
        threading.Thread(target=self._collect, daemon=True).start()

    def _collect(self):
        try:
            while True:
                chunk = self.pty.read(16384, blocking=True)
                if not chunk:
                    if not self.pty.isalive() or self.pty.iseof():
                        return
                    continue
                data = chunk.encode("utf-8") if isinstance(chunk, str) else chunk
                with self.lock:
                    self.buffer = (self.buffer + data)[-HISTORY:]
                    self.offset += len(data)
        except (EOFError, OSError, RuntimeError, WinptyError):
            pass
        finally:
            self.close()

    def close(self):
        with self.lock:
            if self.handle:
                kernel.TerminateProcess(self.handle, 1)
                kernel.WaitForSingleObject(self.handle, 2000)
                kernel.CloseHandle(self.handle)
                self.handle = None
            self.done = True

    def resize(self, cols, rows):
        if (cols, rows) != (self.cols, self.rows):
            self.pty.set_size(cols, rows)
            self.cols, self.rows = cols, rows


class Session:
    def __init__(self, cwd, host, cols, rows, env):
        self.cwd, self.host, self.env = cwd, host, env
        self.clients = 0
        self.windows = {}
        self.active = 0
        self.counter = 0
        self.new(cols, rows)

    def new(self, cols, rows):
        if len(self.windows) >= 16:
            raise HTTPException(409, "Close a terminal window before opening another.")
        console = Console(self.cwd, self.host, cols, rows, self.env)
        self.windows[self.counter] = console
        self.active = self.counter
        self.counter += 1

    @property
    def current(self):
        return self.windows[self.active]

    def close(self):
        for console in list(self.windows.values()):
            console.close()

    def action(self, action, target):
        indices = list(self.windows)
        if action == "new-window":
            self.new(self.current.cols, self.current.rows)
        elif action in ("next-window", "previous-window"):
            step = 1 if action == "next-window" else -1
            self.active = indices[(indices.index(self.active) + step) % len(indices)]
        elif action in ("kill-window", "select-window"):
            index = next((i for i in indices if str(i) == target), None)
            if index is None:
                raise HTTPException(404, "Unknown terminal window.")
            if action == "select-window":
                self.active = index
            elif len(indices) == 1:
                raise HTTPException(409, "Close the session to remove the last window.")
            else:
                if self.active == index:
                    self.active = next(i for i in indices if i != index)
                self.windows.pop(index).close()
        else:
            raise HTTPException(400, "This action requires tmux. Use a new Windows terminal window instead.")


def lookup(sid):
    session = sessions.get(sid)
    if session:
        live = {i: c for i, c in session.windows.items() if not c.done}
        if not live:
            sessions.pop(sid, None)
            return None
        if session.active not in live:
            session.active = next(iter(live))
        session.windows = live
    return session


def ensure(sid, cwd, host, cols, rows, env):
    session = lookup(sid)
    if session:
        if session.host != host:
            raise HTTPException(409, "Close the current terminal before changing SSH host.")
        session.current.resize(cols, rows)
        return False
    sessions[sid] = Session(cwd, host, cols, rows, env)
    return True


def snapshot(sid, name, created, lines, timestamp):
    session = sessions.get(sid)
    c = session.current if session else None
    if c and c.done:
        c = None
    text = c.buffer.decode("utf-8", "replace") if c else ""
    return dict(session_id=sid, name=name, exists=bool(c), created=created,
                cwd=session.cwd if c else None, command=c.command if c else None,
                pane_pid=c.pty.pid if c else None, attached=session.clients if c else 0,
                columns=c.cols if c else None, rows=c.rows if c else None,
                lines=lines, text="\n".join(text.splitlines()[-lines:]), updated_at=timestamp)


def windows(sid, name):
    session = sessions.get(sid)
    c = session.current if session else None
    if c and c.done:
        c = None
    return dict(session_id=sid, name=name, exists=bool(c), mouse_enabled=False, pane_zoomed=False,
                windows=[dict(id=f"@{i}", index=i, name=v.command, active=i == session.active, panes=1)
                         for i,v in list(session.windows.items())] if c else [],
                panes=[dict(id=f"%{session.active}", active=True, left=0, top=0,
                            width=c.cols, height=c.rows)] if c else [])


class Client:
    def __init__(self, session):
        self.session = session
        self.console = None
        self.decoder = codecs.getincrementaldecoder("utf-8")("replace")
        self.closed = False
        session.clients += 1

    def close(self):
        if not self.closed:
            self.closed = True
            self.session.clients -= 1

    async def read(self):
        while not self.closed:
            c = self.session.current
            with c.lock:
                if c is not self.console:
                    self.console = c
                    self.position = c.offset - len(c.buffer)
                    return b"\x1bc"
                if self.position < c.offset:
                    start = max(0, self.position - (c.offset - len(c.buffer)))
                    data = c.buffer[start:start + 16384]
                    self.position = c.offset - len(c.buffer) + start + len(data)
                    return data
                if c.done:
                    return b""
            await asyncio.sleep(0.025)
        return b""


def shutdown():
    for session in list(sessions.values()):
        session.close()
    sessions.clear()
