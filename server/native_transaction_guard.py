"""Fail closed before a legacy host can consume unfinished native transactions.

The signed old-install rollback bridge is still a separate acceptance gate;
this guard protects the maintained source without requiring a native wheel.
"""
from __future__ import annotations
import os
from pathlib import Path


def require_recovered_sessions(path: Path, *, sync_absence: bool = False) -> None:
    admin = path.parent / 'admin'
    for name, kind in (('session-transaction.json', 'session transaction'),
                       ('session-event-transaction.json', 'session event transaction'),
                       ('session-cleanups.json', 'session cleanup'),
                       ('provider-fork-transaction.json', 'provider fork transaction'),
                       ('provider-settings-transaction.json', 'provider settings transaction'),
                       ('provider-change-transaction.json', 'provider application change'),
                       ('provider-handoff-transaction.json', 'provider handoff')):
        try:
            os.lstat(admin / name)
        except FileNotFoundError:
            continue
        except OSError as error:
            raise RuntimeError('Cannot verify native session transaction recovery.') from error
        raise RuntimeError(f'Native {kind} recovery is required before using the legacy server.')
    if sync_absence and os.name == 'posix':
        descriptor = None
        try:
            descriptor = os.open(admin, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW | os.O_CLOEXEC)
            os.fsync(descriptor)
        except FileNotFoundError:
            pass
        except OSError as error:
            raise RuntimeError('Cannot synchronize native cleanup recovery.') from error
        finally:
            if descriptor is not None:
                os.close(descriptor)
