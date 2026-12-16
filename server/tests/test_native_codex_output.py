"""Native Codex output helpers compared with maintained source functions.

This is source/protocol projection coverage, not native-client/UI content parity.
"""
import ast
from contextlib import suppress
import json
import os
from pathlib import Path
import re
import subprocess
from typing import Any
import unittest
import uuid

DRIVER=os.environ.get('AGENTSDOCK_NATIVE_OUTPUT_DRIVER')


@unittest.skipUnless(DRIVER,'native output differential fixture not built')
class NativeCodexOutputTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        tree=ast.parse((Path(__file__).resolve().parents[1]/'agent_server.py').read_text())
        names={'codex_app_server_reasoning_summary','codex_app_server_reasoning_plaintext','codex_reasoning_text',
               'codex_app_server_tool','codex_app_server_tool_output','codex_collaboration_thread_ids',
               'clean_assistant_text','concise_error_message','is_codex_reconnect_notice','is_codex_app_server_retry_notice','compact_memory_text'}
        nodes=[node for node in tree.body if isinstance(node,ast.FunctionDef) and node.name in names
               or isinstance(node,ast.Assign) and any(isinstance(target,ast.Name) and target.id=='LEADING_DECORATION_RE' for target in node.targets)]
        cls.native=dict(Any=Any,re=re,json=json,uuid=uuid,suppress=suppress,MAX_FORK_MEMORY_ITEM_CHARS=100000)
        exec(compile(ast.Module(body=nodes,type_ignores=[]),'<maintained-codex-output>','exec'),cls.native)

    def setUp(self):
        self.process=subprocess.Popen([DRIVER],stdin=subprocess.PIPE,stdout=subprocess.PIPE,stderr=subprocess.PIPE,text=True)
        self.addCleanup(self.close)

    def close(self):
        if self.process.poll() is None:self.process.kill()
        self.process.communicate(timeout=5)

    def op(self, value):
        self.process.stdin.write(json.dumps(value)+'\n');self.process.stdin.flush()
        line=self.process.stdout.readline()
        if not line:raise RuntimeError('native output driver ended without receipt')
        return json.loads(line)

    def test_all_native_tool_families_keep_structure_flags_and_receivers(self):
        cases=[
            {'type':'commandExecution','command':'pwd','cwd':'/workspace','aggregatedOutput':'native output','exitCode':0},
            {'type':'commandExecution','command':'false','exitCode':True,'status':'failed'},
            {'type':'fileChange','changes':[{'path':'sample.rs','kind':{'type':'update'}}],'status':'completed'},
            {'type':'mcpToolCall','server':'local','tool':'query','arguments':{'q':'查找'},'result':{'content':[{'type':'text','text':'found'}]}},
            {'type':'dynamicToolCall','namespace':'native','tool':'tool','arguments':False,'contentItems':[{'type':'inputText','text':'done'}],'success':False},
            {'type':'collabAgentToolCall','tool':'spawn_agent','prompt':'inspect','receiverThreadIds':['one','one'],'newThreadId':'two','model':'native','reasoningEffort':'high','agentsStates':{'one':{'status':'completed'}}},
            {'type':'collabToolCall','tool':'wait','receiverThreadId':'one','agentStatus':{'status':'failed'}},
            {'type':'webSearch','query':'native query','action':{'type':'search','queries':['native query']}},
            {'type':'imageView','path':'picture.png'},
            {'type':'imageGeneration','savedPath':'generated.png'},
            {'type':'userMessage','content':[{'type':'text','text':'internal native context'}]},
        ]
        for item in cases:
            item={**item,'id':'native-item'}
            with self.subTest(kind=item['type']):
                actual=self.op({'op':'helpers','item':item,'delta':'fallback'})
                self.assertEqual(actual['tool'],self.native['codex_app_server_tool'](item))
                output,code,error=self.native['codex_app_server_tool_output'](item,'fallback')
                self.assertEqual(actual['result'],{'output':output,'exit_code':code,'is_error':error})
                self.assertEqual(actual['receivers'],self.native['codex_collaboration_thread_ids'](item))

    def test_exposed_summary_plaintext_and_plan_are_independent(self):
        for item in [
            {'summary':['摘要',{'summary_text':'Second'}],'content':['完整第一节','完整第二节'],'encrypted_content':'must never render'},
            {'summary':[{'text':'Summary'}],'text':['Legacy one','Legacy two']},
            {'content':[{'type':'reasoning_text','text':'exposed'},{'type':'output_text','text':'not reasoning'},None,42]},
            {'text':'Plan only','summary':['Summary only']},
            {'text':[],'content':['must not replace explicit empty text array']},
        ]:
            actual=self.op({'op':'helpers','item':item})
            self.assertEqual(actual['summary'],self.native['codex_app_server_reasoning_summary'](item))
            self.assertEqual(actual['plaintext'],self.native['codex_app_server_reasoning_plaintext'](item))
            self.assertEqual(actual['plan'],self.native['codex_reasoning_text'](item))

    def test_native_cleaning_and_retry_error_contract(self):
        for message,params in [('Reconnecting... 2/2',{}),('Reconnecting... 2/2',{'willRetry':False}),('temporary',{'willRetry':True}),('not retry',{})]:
            actual=self.op({'op':'helpers','message':message,'params':params})
            self.assertEqual(actual['retry'],self.native['is_codex_app_server_retry_notice'](params,message))
        for error in [None,'native failure','{"error":{"message":"denied"},"status":401}',{'message':'bad','code':'code'}, {'opaque':'x'*5000}]:
            self.assertEqual(self.op({'op':'helpers','error':error})['error'],self.native['concise_error_message'](error))
        for text in [':rocket: Done.','  🚀 ✅ Native result\n✨ Second line','思考\n  :tool: 原始正文','  normal indentation  ']:
            self.assertEqual(self.op({'op':'helpers','text':text})['clean'],self.native['clean_assistant_text'](text))
