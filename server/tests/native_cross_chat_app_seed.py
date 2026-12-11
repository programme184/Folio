import asyncio,json,os
from pathlib import Path
# Refuse standalone invocation against an inherited real server directory.
fixture=Path(os.environ.get('AGENTSDOCK_NATIVE_ACCEPTANCE_FIXTURE_ROOT','/nonexistent'))
if (not (fixture/'.native-acceptance-fixture').is_file()
        or Path(os.environ.get('AGENTSDOCK_STATE_DIR','/nonexistent')).resolve()!=fixture.resolve()/'state'
        or Path(os.environ.get('HOME','/nonexistent')).resolve()!=fixture.resolve()/'home'):
 raise RuntimeError('Disposable native acceptance fixture required before importing the server')
import agent_server as s
async def main():
 root=Path(os.environ['AGENTSDOCK_STATE_DIR']);root.mkdir(parents=True,exist_ok=True)
 cwd=root/'workspace';cwd.mkdir(exist_ok=True)
 sessions={}
 for id,title,nibble,peer,other in [('sender','Rust Mail Sender','1','recipient','2'),('recipient','Rust Mail Recipient','2','sender','1')]:
  sessions[id]={'id':id,'title':title,'backend':'codex','cwd':str(cwd),'created_at':s.now_iso(),'updated_at':s.now_iso(),
   'provider_cross_chat_routes':[{'route_id':'route_'+nibble*32,'revision':'rev_'+nibble*32,'alias':peer,'target_session_id':peer,'actions':['instruction'],
   'created_at':s.now_iso(),'updated_at':s.now_iso(),'pair_id':'pair_'+'1'*32,'paired_route_id':'route_'+other*32}]}
 s.STORE.sessions=sessions
 await s.CROSS_CHAT.initialize()
 record,_=await s.CROSS_CHAT.create_instruction(envelope_id='native-mail-message',source_session_id='sender',source_run_id='synthetic-native-run',target_session_id='recipient',body='Native Rust mailbox acceptance message.',idempotency_key='native-mail-fixture',authorization_kind='configured_route',authorization_route_id='route_'+'1'*32,authorization_pair_id='pair_'+'1'*32,initial_status='stored')
 await s.CROSS_CHAT.mailbox_call('suppress_wake','recipient',now=s.now_iso())
 await s.publish_chat_mailbox_message(record)
 await s.STORE.save()
 print('Synthetic native mailbox seeded; provider wake suppressed.')
asyncio.run(main())
