"""Host ports for native session settings transitions.

The Rust plan owns settings rules. The transitional host retains its provider
observations, admission lock, backend event publication and save/rollback join.
No standalone Rust API or live provider parity is asserted by this adapter.
"""
from __future__ import annotations
import functools


def install(namespace, *, model, apply, metadata):
    async def update(self, sid, patch):
        async with self._lock:
            session = self.sessions.get(sid)
            if not session:
                raise namespace['HTTPException'](404, 'session not found')
            if 'subagent_limit' in patch:
                namespace['validate_session_subagent_limit']({**session, 'backend': patch.get('backend') or session.get('backend')}, patch['subagent_limit'])
            previous = dict(session)
            runtime = namespace['preview_session_runtime_update'](namespace['codex_provider'].requested_session(session), patch)
            current_backend = str(session.get('backend') or namespace['DEFAULT_BACKEND']).lower()
            prospective_backend = str(runtime.get('backend') or namespace['DEFAULT_BACKEND']).lower()
            if prospective_backend == namespace['BACKEND_OPENCODE'] and ('cwd' in patch or prospective_backend != current_backend):
                cwd = patch.get('cwd') if patch.get('cwd') is not None else session.get('cwd') or namespace['DEFAULT_CWD']
                patch['cwd'] = namespace['validated_opencode_cwd'](str(cwd), status_code=400)
            fields = ('id', 'backend', 'backend_locked', 'session_id', 'claude_session_id', 'codex_thread_id',
                      'cursor_session_id', 'opencode_session_id', 'gemini_session_id', 'codex_provider',
                      'codex_provider_binding', 'codex_provider_revision', '_codex_provider_pending', '_codex_provider_removed',
                      'provider_connection', 'provider_connection_revision', 'model', 'effort', 'folder', 'sort_order',
                      'title', '_title_source', '_title_auto_value', '_title_seed', 'ask_only', 'auto_title_enabled',
                      'opencode_permission_mode', 'opencode_session_cwd', 'opencode_instruction_hash', 'opencode_instruction_version',
                      'gemini_permission_modes', 'subagent_limit', '_codex_subagent_limit_reset_pending',
                      'system_prompt', 'pinned', 'pinned_at', 'archived', 'archived_at', 'updated_at',
                      'claude_permission_mode', 'gemini_permission_mode', 'codex_approval_policy', 'codex_sandbox_mode',
                      'codex_permission_profile', 'codex_approvals_reviewer', 'provider_jobs_access', 'cursor_permission_mode')
            patch_fields = ('backend', 'codex_provider', 'provider_connection', 'model', 'effort', 'title', 'folder', 'cwd',
                            'ask_only', 'auto_title_enabled', 'gemini_permission_mode', 'claude_permission_mode',
                            'codex_approval_policy', 'codex_sandbox_mode', 'codex_approvals_reviewer', 'provider_jobs_access',
                            'cursor_permission_mode', 'opencode_permission_mode', 'codex_permission_profile', 'subagent_limit',
                            'system_prompt', 'pinned', 'archived')
            default_names = {'claude_permission_mode': 'CLAUDE_DEFAULT_PERMISSION_MODE', 'cursor_permission_mode': 'CURSOR_DEFAULT_PERMISSION_MODE',
                             'opencode_permission_mode': 'OPENCODE_DEFAULT_PERMISSION_MODE', 'codex_approval_policy': 'CODEX_DEFAULT_APPROVAL_POLICY',
                             'codex_sandbox_mode': 'CODEX_DEFAULT_SANDBOX_MODE', 'codex_approvals_reviewer': 'CODEX_DEFAULT_APPROVALS_REVIEWER',
                             'provider_jobs_access': 'PROVIDER_JOBS_ACCESS_DEFAULT'}
            control = namespace['session_subagent_limit_control']({**session, 'backend': patch.get('backend') or session.get('backend')}) if patch.get('subagent_limit') is not None else None
            transition = model('plan_update', session={key: session[key] for key in fields if key in session},
                               patch={key: patch[key] for key in patch_fields if key in patch},
                               runtime={key: runtime[key] for key in fields if key in runtime},
                               sessions=[metadata(row) for row in self.sessions.values()],
                               defaults={key: namespace[name] for key, name in default_names.items()},
                               max_prompt_chars=namespace['MAX_SESSION_SYSTEM_PROMPT_CHARS'], subagent_control=control,
                               default_backend=namespace['DEFAULT_BACKEND'], now=namespace['now_iso']())
            apply(session, transition['backend'])
            if transition['backend_event'] is not None:
                await namespace['append_event'](sid, 'backend_changed', transition['backend_event'])
            apply(session, transition['settings'])
            if transition['cancel_title']:
                namespace['cancel_generated_session_title'](sid)
            try:
                await self.save()
            except BaseException:
                if transition['restore_runtime_on_failure']:
                    session.clear()
                    session.update(previous)
                    await self.persist_restored_state(durable=True)
                if transition['restore_jobs_on_failure']:
                    if 'provider_jobs_access' in previous:
                        session['provider_jobs_access'] = previous['provider_jobs_access']
                    else:
                        session.pop('provider_jobs_access', None)
                    await self.persist_restored_state(durable=True)
                raise
            namespace['HISTORY_SEARCH_DIRTY'].add(sid)
            return session

    cls = namespace['SessionStore']
    cls.update = functools.wraps(cls.update)(update)
