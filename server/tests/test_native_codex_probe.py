"""Probe policy plus owned CLI/startup cancellation; fake SDK is not parity proof."""
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import time
import unittest

import codex_provider as provider

DRIVER = os.environ.get('AGENTSDOCK_NATIVE_PROBE_DRIVER')


@unittest.skipUnless(DRIVER and Path(DRIVER).is_file(), 'native probe driver not built')
class NativeCodexProbeTests(unittest.TestCase):
    def call(self, **value):
        result = subprocess.run([DRIVER], input=json.dumps(value) + '\n', capture_output=True,
                                text=True, timeout=15, env={'PATH': '/nonexistent'})
        self.assertEqual(result.returncode, 0, result.stderr)
        return json.loads(result.stdout)

    def test_error_classification_precedence_and_public_messages_match(self):
        values = [None, {}, 17, 'failed', '401 model_not_found', '403 unsupported_parameter',
                  'MODEL_NOT_FOUND', 'unknown model', 'model does not exist', 'unsupported_parameter',
                  'reasoning.effort is not supported', 'reasoning_summary invalid value',
                  'tools[0] unknown field', 'custom tool unsupported', '405 method not allowed',
                  '/responses is not supported', 'cannot post /v1/responses', 'connection refused',
                  'DNS error', 'failed to lookup address', 'request timed out', 'error sending request',
                  {'message': 'unrecognized request argument', 'private': 'synthetic-nonpublic-error'}]
        for value in values:
            status = provider.classify_failure(value)
            expected = provider.test_result(status)
            output = self.call(op='classify', error=value)
            self.assertEqual(output, {key: expected[key] for key in ('status', 'message')})
            self.assertNotIn('synthetic-nonpublic-error', json.dumps(output))

    def test_native_turn_overrides_clear_inherited_effort_and_prompts_match(self):
        for effort in ('', 'high', 'minimal'):
            for summary in ('none', 'auto', 'unexpected'):
                self.assertEqual(self.call(op='overrides', model='model', effort=effort, summary=summary),
                                 provider.turn_overrides('model', effort, summary=summary))
        self.assertEqual(self.call(op='contract'), {'tool': provider.TEST_TOOL, 'instructions': provider.TEST_INSTRUCTIONS,
                                                  'prompt': provider.TEST_PROMPT, 'summary_prompt': provider.SUMMARY_TEST_PROMPT})

    def fake(self, root, stage):
        executable = root / 'fake-sdk'
        # This owned peer supplies only schema/catalog/init. It never receives a
        # model request and is not used as a native CLI acceptance oracle.
        script = '''import json,os,sys,time,signal
args=sys.argv[1:]
if 'generate-json-schema' in args:
    if STAGE == 'catalog':
        with open('catalog.pid.tmp','w') as stream:stream.write(str(os.getpid()))
        os.replace('catalog.pid.tmp','catalog.pid')
        signal.signal(signal.SIGTERM,signal.SIG_IGN)
        time.sleep(30)
    target=args[args.index('--out')+1];os.mkdir(target)
    properties={name:{} for name in ('excludeTurns','runtimeWorkspaceRoots','cwd','developerInstructions','config','sandbox','approvalPolicy','permissions','approvalsReviewer')}
    properties['ephemeral']={'type':['boolean']}
    schema={'definitions':{'ThreadForkParams':{'properties':properties},'TurnStartParams':{'properties':{'environments':{'type':['array'],'description':'disables environment access'}}}}}
    with open(os.path.join(target,'codex_app_server_protocol.v2.schemas.json'),'w') as stream:json.dump(schema,stream)
elif args[-2:] == ['debug','models']:
    print(json.dumps({'models':[{'slug':'model'}]}))
else:
    with open('opening.pid.tmp','w') as stream:stream.write(str(os.getpid()))
    os.replace('opening.pid.tmp','opening.pid')
    time.sleep(0.3)
    for line in sys.stdin:
        request=json.loads(line)
        if request.get('method')=='initialize':print(json.dumps({'id':request['id'],'result':{}}),flush=True)
'''
        executable.write_text(f'#!{sys.executable} -I\nSTAGE={stage!r}\n' + script)
        executable.chmod(0o700)
        return executable

    def test_caller_loss_and_shutdown_join_catalog_and_startup_before_directory_release(self):
        for stage, drop in (('catalog', False), ('opening', False), ('opening', True)):
            with self.subTest(stage=stage, drop=drop), tempfile.TemporaryDirectory() as directory:
                root = Path(directory)
                workspace = root / 'workspace'
                workspace.mkdir(mode=0o700)
                executable = self.fake(root, stage)
                request = {'executable': str(executable), 'workspace': str(workspace), 'environment': {},
                           'selection': {'base_url': 'http://127.0.0.1:9/v1', 'api_key': 'synthetic-probe-key', 'model': 'model'},
                           'controlled': True, 'drop_caller': drop}
                process = subprocess.Popen([DRIVER], stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                           stderr=subprocess.PIPE, text=True, env={'PATH': '/nonexistent'})
                try:
                    process.stdin.write(json.dumps(request) + '\n'); process.stdin.flush()
                    marker = workspace / f'{stage}.pid'
                    deadline = time.monotonic() + 5
                    while not marker.exists():
                        self.assertIsNone(process.poll(), 'fixture ended before reaching its phase')
                        if time.monotonic() >= deadline:
                            self.fail('owned process did not reach its phase')
                        time.sleep(0.005)
                    pid = int(marker.read_text())
                    process.stdin.write('cancel\n'); process.stdin.flush()
                    output, errors = process.communicate(timeout=10)
                    self.assertEqual(process.returncode, 0, errors)
                    self.assertEqual(json.loads(output), {'error': 'Closed'})
                    self.assertNotIn('synthetic-probe-key', output + errors)
                    with self.assertRaises(ProcessLookupError):
                        os.kill(pid, 0)
                finally:
                    if process.poll() is None:
                        process.kill(); process.communicate(timeout=5)
