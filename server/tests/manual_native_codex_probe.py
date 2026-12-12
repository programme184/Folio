"""Actual isolated Codex compatibility probes against deterministic model stubs.

Compares the maintained Python probe with the native Rust probe, including tool
round trips, continuation and summary evidence. This is not live-model or UI
acceptance and does not operate an installed application/account.
"""
import argparse
import asyncio
import json
import os
from pathlib import Path
import tempfile

import codex_provider as provider
from server.tests.native_responses_fixture import ResponsesFixture, KEY
from server.tests.native_probe_responses_fixture import ProbeScenario


async def native(options, workspace, selected, environment, **extra):
    workspace.mkdir(mode=0o700)
    process = await asyncio.create_subprocess_exec(str(options.driver), stdin=asyncio.subprocess.PIPE,
                                                   stdout=asyncio.subprocess.PIPE, stderr=asyncio.subprocess.PIPE,
                                                   env={'PATH': '/nonexistent'})
    request = {'workspace': str(workspace), 'executable': str(options.codex), 'selection': selected,
               'environment': environment, **extra}
    output, errors = await process.communicate((json.dumps(request) + '\n').encode())
    assert process.returncode == 0, errors.decode()
    assert selected['api_key'] not in output.decode() + errors.decode()
    return json.loads(output)


async def exercise(options):
    os.umask(0o077)
    samples = []
    cases = [('supported', 'normal'), ('unsupported', 'normal'), ('missing', 'normal'), ('unrelated', 'normal'),
             ('supported', 'missing_plan'), ('supported', 'duplicate_ping'),
             ('supported', 'error:401'), ('supported', 'error:405')]
    with tempfile.TemporaryDirectory(prefix='native-connection-probe-') as directory:
        root = Path(directory)
        home = root / 'normal-home'
        codex_home = home / '.codex'
        codex_home.mkdir(parents=True, mode=0o700)
        auth = codex_home / 'auth.json'
        auth.write_text(json.dumps({'auth_mode': 'apikey', 'OPENAI_API_KEY': 'unrelated-normal-synthetic-key'}))
        before = auth.read_bytes()
        environment = {'HOME': str(home), 'CODEX_HOME': str(codex_home), 'PATH': '/usr/bin:/bin',
                       'OPENAI_API_KEY': 'unrelated-normal-synthetic-key', 'AGENT_SERVER_TOKEN': 'unrelated-run-authority',
                       'TMUX': 'synthetic-unrelated-tmux', 'AGENTSDOCK_CHAT_ID': 'synthetic-unrelated-chat'}
        for index, (summary, mode) in enumerate(cases):
            reports, counts = {}, {}
            for runtime in ('rust', 'python'):
                with ResponsesFixture(responder=ProbeScenario(summary=summary, mode=mode)) as model:
                    selected = {'base_url': model.url, 'api_key': KEY, 'model': 'gpt-5.5'}
                    if runtime == 'rust':
                        candidates = [{**selected, **change} for change in (
                            {'api_key': 'different-native-probe-key'}, {'base_url': 'https://different.example.invalid/v1'}, {'model': 'different-model'})]
                        receipt = await native(options, root / f'probe-{index}', selected, environment, candidates=candidates)
                        report = receipt['report']
                        assert receipt['verifies_same'] is report['ok']
                        assert receipt['verifies_candidates'] == [False, False, False]
                        assert 'COMPATIBILITY_' not in receipt['debug']
                    else:
                        report = await provider.test_connection(selected, executable=str(options.codex), environment=environment)
                    reports[runtime] = report
                    counts[runtime] = len(model.requests)
                    for request in model.requests:
                        payload = json.dumps(request)
                        for secret in ('unrelated-normal-synthetic-key', 'unrelated-run-authority',
                                       'synthetic-unrelated-tmux', 'synthetic-unrelated-chat', KEY):
                            assert secret not in payload, 'normal/run credentials entered model context'
                    if mode.startswith('error:'):
                        assert len(model.requests) == 1, 'single-shot probe silently retried a failed model request'
                    if mode == 'normal':
                        assert report['ok'] and all(report['checks'].values())
                    else:
                        assert not report['ok']
                    if summary == 'unsupported' and mode == 'normal':
                        assert report['reasoning_summary_supported'] is False
                    if summary in ('unrelated', 'missing') and mode == 'normal':
                        assert report['reasoning_summary_supported'] is None
            assert reports['rust'] == reports['python'], (summary, mode, reports)
            assert counts['rust'] == counts['python'], (summary, mode, counts)
            samples.append({'summary': summary, 'scenario': mode, 'status': reports['rust']['status'],
                            'summary_check': reports['rust']['summary_check'], 'model_requests_per_runtime': counts['rust']})
            assert auth.read_bytes() == before
        print(json.dumps({'surface': 'actual isolated Codex CLI + Rust/Python probes + deterministic Responses peers',
                          'cases': samples, 'complete_public_reports_match': True,
                          'proof_rejects_changed_endpoint_key_and_model': True,
                          'single_attempt_failures': True, 'synthetic_normal_auth_unchanged': True,
                          'live_model_content_or_application_ui_acceptance': False}))


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--driver', type=Path, required=True)
    parser.add_argument('--codex', type=Path, required=True)
    asyncio.run(exercise(parser.parse_args()))
