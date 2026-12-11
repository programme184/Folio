"""Startup host ports for native recovery decisions.

File deletion/provider cleanup receipts, grant and notification reconciliation,
scalar/equality semantics and save/index ownership remain explicit host ports.
"""
from __future__ import annotations
import asyncio
import functools
from contextlib import suppress


def install(namespace, *, model):
    async def cleanup(session_id):
        with suppress(Exception):
            await asyncio.to_thread(namespace['delete_session_owned_file_records'], session_id)
        with suppress(OSError):
            await asyncio.to_thread(namespace['delete_session_local_roots'], session_id)
        with suppress(Exception):
            await namespace['forget_event_seq'](session_id)
        namespace['HISTORY_SEARCH_DIRTY'].add(session_id)

    async def remove_staged(store):
        def observations():
            rows = []
            for key, row in store.sessions.items():
                if not isinstance(row, dict):
                    continue
                importing = bool(row.get('_history_import_initializing'))
                fork = bool(row.get('_fork_initializing')) and not importing
                rows.append({'key': str(key), 'import_initializing': importing, 'fork_initializing': fork,
                    'backend': str(row.get('backend') or namespace['DEFAULT_BACKEND']).strip().lower() if fork else '',
                    'provider_id': str(row.get('codex_thread_id') or row.get('session_id') or '').strip() if fork else ''})
            return rows
        imports = model('recovery_staging', records=observations(), pending=[], durable=[])['imports']
        for key in imports:
            store.sessions.pop(key, None)
            await cleanup(key)
        if imports:
            namespace['logger'].warning('removed abandoned staged history imports after restart count=%s', len(imports))
        pending = namespace['read_abandoned_fork_thread_ids']()
        durable = set(pending)
        records = observations()
        plan = model('recovery_staging', records=records, pending=sorted(pending), durable=sorted(durable))
        if plan['persist_cleanup']:
            proposed = set(plan['proposed_cleanup'])
            try:
                namespace['write_abandoned_fork_thread_ids'](proposed)
                pending = proposed
                durable = set(proposed)
            except OSError as exc:
                namespace['logger'].warning('could not persist abandoned provider fork cleanup ledger: %s',
                                             namespace['concise_error_message'](exc))
        namespace['ABANDONED_FORK_PROVIDER_THREADS'].clear()
        namespace['ABANDONED_FORK_PROVIDER_THREADS'].update(pending)
        plan = model('recovery_staging', records=records, pending=sorted(pending), durable=sorted(durable))
        for key in plan['removable_forks']:
            store.sessions.pop(key, None)
            await cleanup(key)
        if plan['removable_forks']:
            namespace['logger'].warning('removed abandoned staged session forks after restart count=%s', len(plan['removable_forks']))
        return bool(imports or plan['removable_forks'])

    default_names = {
        'claude_permission_mode': 'CLAUDE_DEFAULT_PERMISSION_MODE',
        'cursor_permission_mode': 'CURSOR_DEFAULT_PERMISSION_MODE',
        'opencode_permission_mode': 'OPENCODE_DEFAULT_PERMISSION_MODE',
        'provider_jobs_access': 'PROVIDER_JOBS_ACCESS_DEFAULT',
        'codex_approval_policy': 'CODEX_DEFAULT_APPROVAL_POLICY',
        'codex_sandbox_mode': 'CODEX_DEFAULT_SANDBOX_MODE',
        'codex_approvals_reviewer': 'CODEX_DEFAULT_APPROVALS_REVIEWER',
        'codex_permission_profile': 'CODEX_DEFAULT_PERMISSION_PROFILE',
    }

    def normalize(row):
        defaults = {key: namespace[value] for key, value in default_names.items()}
        # Only compact coercion/presence observations cross JSON. Goals, private
        # SDK objects and provider authority remain in their original objects.
        text = {key: str(row.get(key) or defaults[key]) for key in (
            'claude_permission_mode', 'cursor_permission_mode', 'opencode_permission_mode', 'provider_jobs_access')}
        text['effort'] = str(row.get('effort') or '')
        cursor_id = row.get('cursor_session_id') or row.get('session_id')
        text['cursor_identity'] = str(cursor_id or '')
        goal = row.get('codex_goal')
        observation = {
            'backend': str(row.get('backend') or namespace['DEFAULT_BACKEND']), 'text': text,
            'gemini_permission_missing': not row.get('gemini_permission_mode'),
            'cursor_identity_present': bool(cursor_id),
            'null_defaults': [key for key in ('codex_approval_policy', 'codex_sandbox_mode', 'codex_approvals_reviewer') if row.get(key) is None],
            'profile_missing': 'codex_permission_profile' not in row,
            'goal_active': isinstance(goal, dict) and str(goal.get('status') or '') == 'active',
            'terminal_marker_present': '_codex_token_usage_terminal' in row,
            'provider_id': str(row.get('codex_thread_id') or row.get('session_id') or '').strip(),
            'session_id': str(row.get('id') or ''),
        }
        return model('recovery_normalize', observation=observation, defaults=defaults,
                     effort_aliases=namespace['CODEX_EFFORT_ALIASES'], efforts=sorted(namespace['CODEX_EFFORTS']), now='')

    def apply(row, assignments, remove):
        changed = False
        for assignment in assignments:
            key, value = assignment['key'], assignment['value']
            if key == '_codex_goal_reconciliation_required':
                row['codex_goal'] = {**row['codex_goal'], 'status': 'paused'}
                value['recorded_at'] = namespace['now_iso']()
            if assignment['force'] or row.get(key) != value:
                row[key] = value
                changed = True
        for key in remove:
            if key in row:
                row.pop(key)
                changed = True
        return changed

    async def load(self):
        from native_transaction_guard import require_recovered_sessions
        require_recovered_sessions(namespace['SESSIONS_FILE'], sync_absence=True)
        namespace['ensure_dirs']()
        namespace['DELETING_SESSIONS'].clear()
        namespace['DELETED_SESSION_TOMBSTONES'].clear()
        namespace['CODEX_THREAD_SESSION_INDEX'].clear()
        with namespace['CODEX_SUBAGENT_INDEX_LOCK']:
            namespace['CODEX_SUBAGENT_SESSION_INDEX'].clear()
            namespace['CODEX_SUBAGENT_STATE'].clear()
        path = namespace['SESSIONS_FILE']
        if path.exists():
            try:
                loaded = namespace['json'].loads(path.read_text())
                if not isinstance(loaded, dict):
                    raise ValueError('sessions registry must be a JSON object')
                self.sessions = loaded
            except Exception as exc:
                raise RuntimeError(f'refusing to replace unreadable sessions registry: {exc}') from exc
        changed = await remove_staged(self)
        durable = False
        for key, row in self.sessions.items():
            for name in ('reconcile_pending_provider_team_mail_grant', 'reconcile_pending_provider_cross_chat_grant'):
                if namespace[name](key, row):
                    changed = durable = True
            for name in ('reconcile_session_emergency_alerts', 'reconcile_session_agent_notifications'):
                if namespace[name](key, row):
                    changed = True
            plan = normalize(row)
            split = plan['before_route_count']
            changed = apply(row, plan['assignments'][:split], plan['remove_before']) or changed
            routes = namespace['stored_provider_cross_chat_routes'](row)
            if row.get('provider_cross_chat_routes') != routes:
                row['provider_cross_chat_routes'] = routes
                changed = True
            audit = namespace['normalized_provider_cross_chat_route_audit'](row.get('provider_cross_chat_route_audit'))
            if row.get('provider_cross_chat_route_audit') != audit:
                row['provider_cross_chat_route_audit'] = audit
                changed = True
            if plan['dropped_effort']:
                namespace['logger'].warning('dropping unsupported Codex effort value=%r', row.get('effort'))
            changed = apply(row, plan['assignments'][split:], plan['remove_after']) or changed
            if plan['index'] is not None:
                provider_id, session_id = plan['index']
                namespace['CODEX_THREAD_SESSION_INDEX'][provider_id] = session_id
        await self.ensure_sort_orders()
        namespace['rebuild_codex_subagent_indexes']()
        if changed:
            await self.save(durable=durable)

    cls = namespace['SessionStore']
    cls.load = functools.wraps(cls.load)(load)
