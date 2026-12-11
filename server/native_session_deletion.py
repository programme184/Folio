"""Retirement policy and rooted cleanup ports for the native session domain.

The maintained host still owns provider/task fences, canonical route/audit
observations, save/rollback joins and post-commit ledger/job/tunnel effects.
"""
from __future__ import annotations
import functools
import json


def install(namespace, *, model, apply, cleanup_files, cleanup_roots):
    def normalized_routes(value):
        if not isinstance(value, list):
            return []
        keys=('route_id','revision','target_session_id','reciprocal_origin_effect_id','pair_id',
              'paired_route_id','alias','created_at','updated_at')
        observations=[]
        for row in value:
            if not isinstance(row, dict):
                continue
            observation={key:str(row.get(key) or '') for key in keys}
            actions=row.get('actions')
            observation['actions']=[str(action or '') for action in actions] if isinstance(actions,(list,tuple)) else None
            observations.append(observation)
        return model('route_projection', routes=observations)
    def retire(sessions, deleted_session_id, deleted_session):
        deleted_routes = namespace['stored_provider_cross_chat_routes'](deleted_session)
        peers = {}
        for route in deleted_routes:
            if not route.get('pair_id'):
                continue
            peer_id = str(route['target_session_id'])
            peer = sessions.get(peer_id)
            if peer is None:
                continue
            revoked = peer.get('_revoked_provider_cross_chat_route_ids', [])
            peers[peer_id] = {'routes': namespace['stored_provider_cross_chat_routes'](peer),
                             'revoked': revoked if isinstance(revoked, list) and all(isinstance(v, str) for v in revoked) else None}
        members = model('delete_pairs_discover', deleted_routes=deleted_routes, sid=deleted_session_id, peers=peers)
        timestamp = namespace['now_iso']()
        for member in members:
            peer_id = member['peer_id']
            peers[peer_id]['audit'] = namespace['normalized_provider_cross_chat_route_audit'](
                sessions[peer_id].get('provider_cross_chat_route_audit'))
        changes = model('delete_pairs_plan', members=members, peers=peers,
                        audit_ids=['audit_' + namespace['uuid'].uuid4().hex for _ in members],
                        now=timestamp, audit_limit=namespace['PROVIDER_CROSS_CHAT_ROUTE_AUDIT_LIMIT'])
        previous = {}
        for peer_id, mutation in changes.items():
            peer = sessions[peer_id]
            previous[peer_id] = {key: peer.get(key) for key in (
                'provider_cross_chat_routes', 'provider_cross_chat_route_audit', 'updated_at',
                '_revoked_provider_cross_chat_route_ids')}
            apply(peer, mutation)
        return previous

    def files(session_id):
        report = json.loads(cleanup_files(str(namespace['FILES_ROOT']), session_id))
        for file_id, error in report['failures']:
            namespace['logger'].warning('failed to remove session-owned file session=%s file_id=%s: %s', session_id, file_id, error)
        return report['removed']

    def roots(session_id):
        try:
            report = json.loads(cleanup_roots(str(namespace['session_dir'](session_id).parent),
                                             str(namespace['code_diffs_dir'](session_id).parent), session_id))
            for entry, error in report['failures']:
                namespace['logger'].warning('failed to remove session-local root session=%s root=%s: %s', session_id, entry, error)
        except OSError as exc:
            # Legacy local-root cleanup is best effort; a safe refusal never
            # broadens deletion to another path or native provider history.
            namespace['logger'].warning('session-local cleanup refused session=%s: %s', session_id, exc)

    for name, function in (('normalized_provider_cross_chat_routes', normalized_routes), ('retire_deleted_provider_cross_chat_pairs', retire),
                           ('delete_session_owned_file_records', files), ('delete_session_local_roots', roots)):
        namespace[name] = functools.wraps(namespace[name])(function)
