"""Temporary async transport to Rust-owned cross-chat transactions.

No SQL, route authority, provider launch or transaction commits live here.
The original Python implementation remains available with the opt-in disabled.
"""
from __future__ import annotations

import asyncio
import functools
import inspect
import json
import sqlite3
import time

import chat_mailbox


def install_native_methods(store_class, namespace):
    from _agentsdock_journal_scan import NativeCrossChatStore

    missing = [name for name, method in vars(store_class).items()
               if not name.startswith('_') and inspect.iscoroutinefunction(method)
               and not NativeCrossChatStore.supports(name)]
    if missing:
        raise RuntimeError('Native cross-chat implementation missing operations: ' + ', '.join(missing))

    legacy_connect = store_class._connect

    @functools.wraps(legacy_connect)
    def legacy_connection(self):
        if getattr(self, '_native_cross_chat', None) is not None:
            raise RuntimeError('Native cross-chat owns this database; Python SQLite connections are disabled')
        return legacy_connect(self)

    store_class._connect = legacy_connection

    def make_method(name, original):
        signature = inspect.signature(original)

        @functools.wraps(original)
        async def invoke(self, *args, **kwargs):
            bound = signature.bind(self, *args, **kwargs)
            bound.apply_defaults()
            arguments = dict(bound.arguments)
            arguments.pop('self')
            if name == 'mailbox_call':
                mailbox_name = arguments['name']
                function = getattr(chat_mailbox, mailbox_name)
                mailbox_bound = inspect.signature(function).bind(None, *arguments['args'], **arguments['kwargs'])
                mailbox_bound.apply_defaults()
                mailbox_arguments = dict(mailbox_bound.arguments)
                mailbox_arguments.pop('connection')
                if 'allowed_pair_ids' in mailbox_arguments:
                    pairs = mailbox_arguments['allowed_pair_ids']
                    if isinstance(pairs, (str, bytes)):
                        raise ValueError('Expected current authorized pairs')
                    mailbox_arguments['allowed_pair_ids'] = list(pairs)
                arguments = {'name': mailbox_name, 'arguments': mailbox_arguments}
            if 'source_user_instruction' in arguments:
                value = arguments['source_user_instruction']
                arguments['source_user_instruction'] = '' if value is None else str(value)
            if arguments.get('expected') is not None:
                arguments['expected'] = sorted(arguments['expected'])
            payload = json.dumps(arguments, ensure_ascii=True, separators=(',', ':'))
            now = namespace['now_iso']()
            epoch = time.time()

            def operation():
                native = getattr(self, '_native_cross_chat', None)
                if native is None:
                    native = NativeCrossChatStore(self.path)
                    self._native_cross_chat = native
                response = json.loads(native.call_json(name, payload, now, epoch, namespace['SERVER_INSTANCE_ID']))
                if 'error' in response:
                    error = response['error']
                    if error['kind'] == 'http':
                        raise namespace['HTTPException'](status_code=error['status'], detail=error['message'])
                    kind = {'invalid': ValueError, 'sqlite': sqlite3.OperationalError,
                            'integrity': sqlite3.IntegrityError, 'io': OSError,
                            'mailbox_conflict': chat_mailbox.MailboxConflict}.get(error['kind'], RuntimeError)
                    raise kind(error['message'])
                return response['ok']

            # Preserve the existing store's serialization across the temporary
            # native/legacy feature boundary. Native performs no Python calls.
            task = asyncio.create_task(self._call(operation))
            if name == 'mailbox_call':
                try:
                    result = await asyncio.shield(task)
                except asyncio.CancelledError:
                    await namespace['join_task_despite_caller_cancellation'](task)
                    raise
            else:
                result = await task
            if name == 'initialize':
                self._initialized = True
            if name in {'create_instruction', 'pending_exchange_lifecycle', 'create_route_exchange_request',
                        'mark_reciprocal_route_applied', 'downgrade_live_exchange', 'create_initial_exchange_leg',
                        'commit_exchange_response', 'cancel_exact_queued_exchange_leg', 'cancel_exchange',
                        'finish_exchange_leg', 'create_exchange_status_leg'} and result is not None:
                return tuple(result)
            if name == 'pending_reciprocal_route_effects':
                return [tuple(pair) for pair in result]
            return result
        return invoke

    for name, method in list(vars(store_class).items()):
        if inspect.iscoroutinefunction(method) and NativeCrossChatStore.supports(name):
            setattr(store_class, name, make_method(name, method))
