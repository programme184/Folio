"""Real SDK plus durable fork port; model stub, no app adoption or live parity."""
import argparse
import asyncio
import hashlib
import json
import os
from pathlib import Path
import tempfile

from server.tests.manual_native_codex_transport import Driver
from server.tests.manual_native_codex_forks import fixture_config
from server.tests.native_responses_fixture import ResponsesFixture, KEY, REPLY


async def exercise(options):
    os.umask(0o077)
    with tempfile.TemporaryDirectory(prefix='native-durable-sdk-fork-') as directory, ResponsesFixture() as model:
        root = Path(directory)
        home = root / 'home'
        codex_home = home / '.codex'
        codex_home.mkdir(parents=True)
        (codex_home / 'config.toml').write_text(fixture_config(model.url))
        env = {'HOME': str(home), 'CODEX_HOME': str(codex_home), 'PATH': '/usr/bin:/bin',
               'NATIVE_FIXTURE_KEY': KEY, 'XDG_CONFIG_HOME': str(root/'config'), 'XDG_CACHE_HOME': str(root/'cache')}
        state = root / 'state'
        async def start():
            return await Driver.start(options.driver, options.codex, root, env,
                                      options={'fork_state_dir': str(state), 'protected_environment_keys': ['NATIVE_FIXTURE_KEY']})
        client = await start()
        async def op(**operation):
            result = await client.op(operation)
            assert 'result' in result, operation['op']
            return result['result']
        try:
            parent = await op(op='thread_start', params={'cwd': str(root), 'ephemeral': False, 'approvalPolicy': 'never', 'sandbox': 'read-only'})
            await op(op='begin_turn', thread=parent, input=[{'type': 'text', 'text': 'Return the deterministic fixture reply.'}])
            turn = await op(op='accept_turn')
            while True:
                event = (await op(op='turn_next'))['notification']
                if event['method'] == 'turn/completed':
                    assert event['params']['turn']['status'] == 'completed'
                    break
            await op(op='turn_close')
            original = await op(op='thread_read', thread=parent, include_turns=True)
            assert REPLY in json.dumps(original)
            parent_path = Path(original['path'])
            parent_path.relative_to(root)
            digest = hashlib.sha256(parent_path.read_bytes()).digest()
            params = {'cwd': str(root), 'ephemeral': False, 'deferGoalContinuation': True}
            await op(op='subscribe', name='events')
            await op(op='fork_begin', name='abandoned', thread=parent, last_turn_id=turn['initial_turn_id'], params=params)
            while True:
                event = (await op(op='next_notification', name='events'))['notification']
                child = event.get('params', {}).get('thread', {})
                if event['method'] == 'thread/started' and child.get('forkedFromId') == parent:
                    abandoned = child['id']
                    break
            result = await op(op='fork_cancel', name='abandoned')
            assert result['fork_failure']['unretired'] == []
            assert (await op(op='fork_ledger'))['pending'] == []
            rejected = await client.op({'op': 'thread_read', 'thread': abandoned, 'include_turns': True})
            assert rejected.get('kind') == 'Rejected'
            receipt = await op(op='thread_fork', thread=parent, last_turn_id=turn['initial_turn_id'], params=params)
            assert isinstance(receipt, str) and receipt != parent
            assert (await op(op='fork_ledger'))['pending'] == [receipt]
            binding = state/'admin/codex-provider'/('thread-'+hashlib.sha256(receipt.encode()).hexdigest()+'.json')
            assert json.loads(binding.read_text()) == {'binding': None, 'credential_id': None}
            fenced = await client.op({'op': 'thread_read', 'thread': receipt, 'include_turns': True})
            assert fenced.get('kind') == 'Ownership'
            await client.close()
            client = await start()
            assert (await op(op='fork_ledger'))['pending'] == [receipt]
            fenced = await client.op({'op': 'thread_resume', 'thread': receipt, 'params': {}})
            assert fenced.get('kind') == 'Ownership'
            assert REPLY in json.dumps(await op(op='thread_read', thread=parent, include_turns=True))
            assert hashlib.sha256(parent_path.read_bytes()).digest() == digest
            print(json.dumps({'surface': 'isolated real Codex SDK + Rust durable fork port; loopback model stub',
                              'native_turn_completed': True, 'cancel_cleanup_reference_resolved': True,
                              'binding_before_receipt': True, 'uncommitted_receipt_fenced_across_restart': True,
                              'parent_history_bytes_preserved': True, 'application_session_adoption': False,
                              'live_model_or_desktop_parity': False}))
        finally:
            await client.close()


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--driver', type=Path, required=True)
    parser.add_argument('--codex', type=Path, required=True)
    asyncio.run(exercise(parser.parse_args()))
