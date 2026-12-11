"""Transitional host composition for the Rust session domain.

The host retains provider facts, global admission locks and its coalesced
persistence/event ownership. Selected native operations never fall back after
explicit opt-in. This is not the complete SessionStore or a Rust API server.
"""
from __future__ import annotations
import functools
import asyncio
import os
import json
import math

ORDER_FIELDS = ('id', 'folder', 'pinned', 'archived', 'sort_order', 'created_at', 'updated_at')


def install(namespace):
    from _agentsdock_journal_scan import session_model_json, session_model_operations, session_public as native_projection, cleanup_session_files, cleanup_session_roots
    required = {'recovery_staging', 'recovery_normalize', 'creation_backend', 'creation_runtime_source', 'creation_identities', 'creation_record', 'permission_catalog', 'plan_update', 'mark_read', 'mark_unread', 'mark_backend_started', 'sorted_indices', 'missing_orders', 'reorder', 'adopt_auto_title'}
    required.update(('route_projection', 'delete_pairs_discover', 'delete_pairs_plan', 'cleanup_session_files', 'cleanup_session_roots'))
    missing = required.difference(session_model_operations())
    if missing:
        raise ImportError('Native session model is incomplete: ' + ', '.join(sorted(missing)))

    def model(operation, **payload):
        result = json.loads(session_model_json(operation, json.dumps(payload, ensure_ascii=True, separators=(',', ':'))))
        if 'error' in result:
            error = result['error']
            raise namespace['HTTPException'](status_code=error['status'], detail=error['message'])
        return result['ok']

    catalog = model('permission_catalog')
    for request_type in ('CreateSessionRequest', 'UpdateSessionRequest'):
        schema = namespace[request_type].model_json_schema()['properties']
        for field, choices in catalog.items():
            declared = {choice for variant in schema[field].get('anyOf', [schema[field]]) for choice in variant.get('enum', [])}
            if set(choices) != declared:
                raise ImportError('Native permission vocabulary differs from supported API: ' + field)

    def metadata(session):
        result = {key: session[key] for key in ORDER_FIELDS if key in session}
        order = result.get('sort_order')
        if isinstance(order, float) and not math.isfinite(order):
            result['sort_order'] = str(order)
        return result

    def sorted_sessions(sessions):
        if len(sessions) < 2:
            return list(sessions)
        indices = model('sorted_indices', sessions=[metadata(row) for row in sessions])
        return [sessions[index] for index in indices]

    def apply(session, patch):
        for key in patch['remove']:
            session.pop(key, None)
        session.update(patch['set'])

    original_public = namespace['public_session']

    @functools.wraps(original_public)
    def public_session(session, *, summary=False):
        codex = namespace['codex_provider']
        choice = codex.session_choice(session.get('codex_provider'))
        alert, count = namespace['emergency_summary'](session)
        facts = {
            'unread_recovery_pending': str(session.get('id') or '') in namespace['NON_JOB_AGENT_RECOVERY_PENDING'],
            'maintenance': namespace['HISTORY_MAINTENANCE_STATE'].get(str(session.get('id') or ''), {}),
            'subagent_control': namespace['session_subagent_limit_control'](session),
            'codex_provider_choice': choice, 'emergency_alert': alert, 'emergency_count': count,
        }
        if (session.get('provider_connection') or 'default') == 'custom':
            facts['provider_connection_catalog'] = namespace['PROVIDER_CONNECTION_STORE'].catalog(session['backend'], session=session, summary=summary)
        available = namespace['CODEX_TRANSPORT'] != namespace['CODEX_TRANSPORT_EXEC']
        if str(session.get('backend') or namespace['DEFAULT_BACKEND']) == namespace['BACKEND_CODEX']:
            facts['codex_provider_control'] = namespace['CODEX_PROVIDER_STORE'].control(session, available=available, summary=summary)
        if choice == 'custom':
            facts['codex_provider_catalog'] = namespace['CODEX_PROVIDER_STORE'].catalog(available=available, session=session, summary=summary)
        if not summary:
            facts.update(provider_jobs_access=namespace['effective_provider_jobs_access'](session),
                         claude_stop_fence_pending=str(session.get('id') or '') in namespace['CLAUDE_STOP_FENCE_SESSIONS'],
                         codex_goal_time_budget_exhausted=namespace['codex_goal_time_budget_is_exhausted'](session))
        return native_projection(session, facts, summary)

    async def ensure_sort_orders(self):
        changes = model('missing_orders', sessions=[metadata(row) for row in self.sessions.values()])
        for sid, patch in changes.items():
            apply(self.sessions[sid], patch)
        if changes:
            await self.save()

    async def reorder(self, sid, direction=None, target_id=None, placement=None, target_folder=None):
        async with self._lock:
            changes = model('reorder', sessions=[metadata(row) for row in self.sessions.values()], sid=sid,
                            direction=direction, target_id=target_id, placement=placement,
                            target_folder=target_folder, now=namespace['now_iso']())
            for key, patch in changes.items():
                apply(self.sessions[key], patch)
            if changes:
                await self.save()
            return sorted_sessions(list(self.sessions.values()))

    async def mark_read(self, sid, last_read_agent_event_seq):
        async with self._lock:
            session = self.sessions.get(sid)
            if not session:
                raise namespace['HTTPException'](404, 'session not found')
            fields = ('latest_agent_event_seq', 'last_read_agent_event_seq', 'unread_notification_seq')
            patch = model('mark_read', session={key: session.get(key) for key in fields},
                          requested=last_read_agent_event_seq, now=namespace['now_iso']())
            apply(session, patch)
            await self.save()
            return session

    async def mark_unread(self, sid):
        async with self._lock:
            session = self.sessions.get(sid)
            if not session:
                raise namespace['HTTPException'](404, 'session not found')
            patch = model('mark_unread', session={'latest_agent_event_seq': session.get('latest_agent_event_seq')}, now=namespace['now_iso']())
            apply(session, patch)
            await self.save()
            return session

    async def mark_backend_started(self, sid, backend):
        async with self._lock:
            session = self.sessions.get(sid)
            if not session:
                raise namespace['HTTPException'](404, 'session not found')
            patch = model('mark_backend_started', session={key: session.get(key) for key in ('backend', 'backend_locked')},
                          backend=backend, default_backend=namespace['DEFAULT_BACKEND'], now=namespace['now_iso']())
            if patch['set']:
                apply(session, patch)
                await self.save()
            return session

    async def adopt_auto_title(self, sid, title, *, source, backend=None, provider_id=None,
                               expected_title=None, expected_runtime=None, prompt_seed=None):
        async with self._lock:
            session = self.sessions.get(sid)
            if not session:
                return False
            fields = ('title', '_title_source', '_title_auto_value', '_fork_initializing',
                      '_history_import_initializing', 'backend', 'session_id', 'claude_session_id',
                      'codex_thread_id', 'cursor_session_id', 'opencode_session_id', 'gemini_session_id',
                      'model', 'codex_provider', 'codex_provider_revision', 'provider_connection',
                      'provider_connection_revision', 'auto_title_enabled', 'archived', 'parent_id', 'fork_from')
            request = dict(title=title, source=source, backend=backend, provider_id=provider_id,
                           expected_title=expected_title, expected_runtime=expected_runtime, prompt_seed=prompt_seed)
            patch = model('adopt_auto_title', session={key: session[key] for key in fields if key in session}, request=request,
                          default_backend=namespace['DEFAULT_BACKEND'], now=namespace['now_iso'](),
                          auto_titles_enabled=os.environ.get('AGENTSDOCK_AUTO_TITLES', '1').strip().lower() not in {'0', 'false', 'off'},
                          shutting_down=namespace['SERVER_SHUTTING_DOWN'],
                          deleting=sid in namespace['DELETING_SESSIONS'] or sid in namespace['DELETED_SESSION_TOMBSTONES'])
            if patch is None:
                return False
            missing = object()
            previous = {key: session.get(key, missing) for key in ('title', '_title_source', '_title_auto_value', '_title_seed', 'updated_at')}
            apply(session, patch)
            try:
                await self.save()
            except asyncio.CancelledError:
                namespace['HISTORY_SEARCH_DIRTY'].add(sid)
                raise
            except BaseException:
                for key, value in previous.items():
                    if value is missing:
                        session.pop(key, None)
                    else:
                        session[key] = value
                raise
            namespace['HISTORY_SEARCH_DIRTY'].add(sid)
            return True

    cls = namespace['SessionStore']
    for function in (ensure_sort_orders, reorder, mark_read, mark_unread, mark_backend_started, adopt_auto_title):
        original = getattr(cls, function.__name__)
        setattr(cls, function.__name__, functools.wraps(original)(function))
    namespace['public_session'] = public_session
    namespace['sorted_sessions'] = functools.wraps(namespace['sorted_sessions'])(sorted_sessions)

    from native_session_updates import install as install_updates
    install_updates(namespace, model=model, apply=apply, metadata=metadata)
    from native_session_creation import install as install_creation
    install_creation(namespace, model=model, metadata=metadata)
    from native_session_recovery import install as install_recovery
    install_recovery(namespace, model=model)
    from native_session_deletion import install as install_deletion
    install_deletion(namespace, model=model, apply=apply, cleanup_files=cleanup_session_files, cleanup_roots=cleanup_session_roots)
