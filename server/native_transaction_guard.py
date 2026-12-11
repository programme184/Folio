"""Fail closed before a legacy host can consume unfinished native transactions.

The signed old-install rollback bridge is still a separate acceptance gate;
this guard protects the maintained source without requiring a native wheel.
"""
from __future__ import annotations
import os
from pathlib import Path


def require_recovered_sessions(path: Path) -> None:
    marker = path.parent / 'admin' / 'session-transaction.json'
    try:
        os.lstat(marker)
    except FileNotFoundError:
        return
    except OSError as error:
        raise RuntimeError('Cannot verify native session transaction recovery.') from error
    raise RuntimeError('Native session transaction recovery is required before using the legacy server.')
