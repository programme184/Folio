"""Provider/filesystem/event ports for Rust-owned creation rules.

The maintained host still owns create admission and failure cleanup. This is
not standalone native provider execution or a completed lifecycle cutover.
"""
from __future__ import annotations

import asyncio
import functools
from contextlib import suppress
from pathlib import Path


def install(namespace, *, model, metadata):
    async def create(self, req, *, parent_id=None, initializing_fork=False,
                     initializing_import=False, runtime_defaults=None, agent_creation=None):
        request = req.model_dump()
        def select(*keys):
            return {key: request[key] for key in keys}
        backend = model('creation_backend', request=select('backend', 'ask_only'), default_backend=namespace['DEFAULT_BACKEND'])
        namespace['validate_session_subagent_limit']({'backend': backend}, req.subagent_limit)
        parent = (self.sessions.get(parent_id) or {}) if parent_id else None
        runtime_keys = ('codex_provider', 'codex_provider_binding', 'codex_provider_revision',
                        'provider_connection', 'provider_connection_revision')
        source = model('creation_runtime_source',
                       request=select('codex_provider', 'provider_connection', 'provider_session_id',
                                      'session_id', 'claude_session_id', 'opencode_session_id'), backend=backend,
                       defaults={key: runtime_defaults.get(key) for key in runtime_keys} if runtime_defaults is not None else None,
                       parent={key: parent.get(key) for key in runtime_keys} if parent is not None else None,
                       fork=initializing_fork)
        runtime = namespace['preview_session_runtime_update'](source, {
            'codex_provider': req.codex_provider, 'provider_connection': req.provider_connection,
            'model': req.model, 'effort': req.effort})
        cwd = req.cwd or namespace['DEFAULT_CWD']
        if backend == namespace['BACKEND_GEMINI']:
            if req.provider_session_id or req.session_id or req.import_history:
                from gemini_import import initial_history
                from gemini_acp_client import GeminiProtocolError
                try:
                    await asyncio.to_thread(initial_history, namespace['sys'].modules[namespace['__name__']],
                        namespace['runner_env'](), req.provider_session_id or req.session_id or '',
                        str(Path(cwd).expanduser().resolve()))
                except (GeminiProtocolError, OSError, ValueError):
                    raise namespace['HTTPException'](400, 'Gemini history does not uniquely match this session ID and workspace.') from None
            if not Path(cwd).expanduser().is_dir():
                raise namespace['HTTPException'](400, 'Gemini requires an existing workspace directory.')
            cwd = str(Path(cwd).expanduser().resolve())
        if backend == namespace['BACKEND_OPENCODE']:
            cwd = namespace['validated_opencode_cwd'](cwd, status_code=400)
        ids = model('creation_identities', request=select('title', 'provider_session_id', 'session_id',
                    'claude_session_id', 'codex_thread_id', 'cursor_session_id', 'opencode_session_id'),
                    backend=backend, importing=initializing_import)
        namespace['ensure_codex_thread_not_pending_fork_cleanup'](ids['codex_thread_id'])
        if backend == namespace['BACKEND_CODEX']:
            store = namespace['CODEX_PROVIDER_STORE']
            store.require_thread(ids['codex_thread_id'], store.for_session(runtime))
        provider_title = None
        if ids['active_provider_id'] and ids['automatic_title'] and not (parent_id or initializing_fork or initializing_import):
            try:
                provider_title = await asyncio.wait_for(asyncio.to_thread(namespace['read_native_session_title'],
                    {'backend': backend, 'session_id': ids['active_provider_id'], 'cwd': req.cwd or namespace['DEFAULT_CWD']}), timeout=1.0)
            except Exception as exc:
                namespace['logger'].debug('resume title lookup skipped error=%s', type(exc).__name__)
        sid = f"sess_{namespace['uuid'].uuid4().hex[:16]}"
        namespace['ensure_dirs'](sid)
        now = namespace['now_iso']()
        default_names = {
            'claude_permission_mode': 'CLAUDE_DEFAULT_PERMISSION_MODE',
            'cursor_permission_mode': 'CURSOR_DEFAULT_PERMISSION_MODE',
            'opencode_permission_mode': 'OPENCODE_DEFAULT_PERMISSION_MODE',
            'codex_approval_policy': 'CODEX_DEFAULT_APPROVAL_POLICY',
            'codex_sandbox_mode': 'CODEX_DEFAULT_SANDBOX_MODE',
            'codex_permission_profile': 'CODEX_DEFAULT_PERMISSION_PROFILE',
            'codex_approvals_reviewer': 'CODEX_DEFAULT_APPROVALS_REVIEWER',
            'provider_jobs_access': 'PROVIDER_JOBS_ACCESS_DEFAULT',
        }
        runtime_fields = (*runtime_keys, 'model', 'effort')
        session = model('creation_record', request=request, identities=ids,
                        sessions=[metadata(row) for row in self.sessions.values()],
                        id=sid, now=now, backend=backend, cwd=cwd,
                        runtime={key: runtime.get(key) for key in runtime_fields},
                        defaults={key: namespace[value] for key, value in default_names.items()},
                        parent_id=parent_id, provider_title=provider_title, fork=initializing_fork,
                        importing=initializing_import, agent_created=agent_creation is not None,
                        max_prompt_chars=namespace['MAX_SESSION_SYSTEM_PROMPT_CHARS'])
        # Host-owned opaque data stays out of the JSON adapter, preserving its
        # existing shallow-copy/sanitization contract and third-party values.
        if agent_creation is not None:
            session['_agent_chat_creation'] = dict(agent_creation)
        if initializing_fork and parent_id:
            parent = self.sessions.get(parent_id) or {}
            if isinstance(parent.get('codex_config_overrides'), dict):
                session['codex_config_overrides'] = namespace['sanitize_codex_thread_config'](
                    parent['codex_config_overrides'], source=f'session {parent_id}')
        try:
            async with self._lock:
                self.sessions[sid] = session
                await self.save()
            await namespace['append_event'](sid, 'session_created', {'session': namespace['public_session'](session)})
        except BaseException:
            async def rollback():
                async with self._lock:
                    if self.sessions.get(sid) is session:
                        self.sessions.pop(sid, None)
                    try:
                        await self.save()
                    except BaseException as exc:
                        namespace['logger'].warning('failed to persist session-create rollback session=%s: %s',
                            sid, namespace['concise_error_message'](exc))
                with suppress(BaseException):
                    await asyncio.to_thread(namespace['delete_session_owned_file_records'], sid)
                with suppress(OSError):
                    await asyncio.to_thread(namespace['delete_session_local_roots'], sid)
                with suppress(BaseException):
                    await namespace['forget_event_seq'](sid)
                namespace['HISTORY_SEARCH_DIRTY'].add(sid)
            task = asyncio.create_task(rollback())
            with suppress(BaseException):
                await namespace['join_task_despite_caller_cancellation'](task)
            raise
        return session

    cls = namespace['SessionStore']
    cls.create = functools.wraps(cls.create)(create)
