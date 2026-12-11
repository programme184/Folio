"""Opt-in offscreen desktop acceptance on exclusively disposable app/server state.

Build the Electron source first. Run with --native-pythonpath pointing to the
built/installed extension directory. Evidence is synthetic and retained in the
printed temporary directory; no installed app or user service is touched.
"""
import argparse,base64,json,os,select,signal,socket,subprocess,tempfile,time,urllib.request
from contextlib import suppress
from pathlib import Path
from websockets.sync.client import connect
parser=argparse.ArgumentParser(description=__doc__)
parser.add_argument('--native-pythonpath',type=Path,required=True)
parser.add_argument('--session-model',action='store_true',help='Exercise native session list/read metadata too')
parser.add_argument('--settings-update',action='store_true',help='Exercise native rename, pin/unpin, archive/unarchive and restart')
parser.add_argument('--creation',action='store_true',help='Exercise native creation rules, failed save/retry and repeated creation; requires --session-model')
parser.add_argument('--startup-recovery',action='store_true',help='Seed stale Codex/Claude process state and a staged history import; requires --session-model')
parser.add_argument('--deletion',action='store_true',help='Exercise delete failure/retry, pair retirement and owned cleanup; requires --creation')
parser.add_argument('--native-registry-binary',type=Path,help='Verify a copy of the app-generated snapshot in independent agentsd; does not cut over the UI')
parser.add_argument('--registry-recovery-fixture',type=Path,help='Test-only prepared-transaction generator; requires --native-registry-binary')
parser.add_argument('--registry-cleanup-fixture',type=Path,help='Test-only committed-retirement generator; requires --native-registry-binary')
options=parser.parse_args()
if options.registry_recovery_fixture and not options.native_registry_binary:parser.error('--registry-recovery-fixture requires --native-registry-binary')
if options.registry_cleanup_fixture and not options.native_registry_binary:parser.error('--registry-cleanup-fixture requires --native-registry-binary')
if options.creation and not options.session_model:parser.error('--creation requires --session-model')
if options.startup_recovery and not options.session_model:parser.error('--startup-recovery requires --session-model')
if options.deletion and not options.creation:parser.error('--deletion requires --creation')
repo=Path(__file__).resolve().parents[2]
root=Path(tempfile.mkdtemp(prefix='agentsdock-native-mail-app-'))
(root/'.native-acceptance-fixture').touch(mode=0o600)
(root/'home').mkdir(mode=0o700);(root/'app').mkdir();processes=[];logs=[]
def port():
 with socket.socket() as sock:sock.bind(('127.0.0.1',0));return sock.getsockname()[1]
server_port,debug_port=port(),port();url=f'http://127.0.0.1:{server_port}'
base_env={key:value for key,value in os.environ.items() if not key.startswith(('AGENTSDOCK_','AGENTS_SERVER_','ZENITHBOT_AGENT_','ZENITHDOCK_')) or key.startswith('AGENTSDOCK_RUST_')}
env={**base_env,'HOME':str(root/'home'),'XDG_CONFIG_HOME':str(root/'config-home'),'XDG_DATA_HOME':str(root/'data-home'),'XDG_CACHE_HOME':str(root/'cache-home'),'AGENTSDOCK_STATE_DIR':str(root/'state'),'AGENTS_SERVER_CONFIG_DIR':str(root/'server-config'),'CODEX_SESSIONS_ROOT':str(root/'codex'),'CLAUDE_PROJECTS_ROOT':str(root/'claude'),'PYTHONPATH':str(options.native_pythonpath.resolve())+':'+str(repo/'server'),'AGENTSDOCK_NATIVE_ACCEPTANCE_FIXTURE_ROOT':str(root),'AGENTSDOCK_RUST_CROSS_CHAT':'1','AGENTSDOCK_AGENT_TOKEN':'synthetic-mail-token','AGENTSDOCK_TEAM_HUB_MODE':'disabled','AGENTSDOCK_USER_DATA':str(root/'app'),'AGENTSDOCK_DISABLE_LOCAL_SERVER_DISCOVERY':'1','AGENTSDOCK_DISABLE_ANALYTICS':'1'}
# Terminal retirement must also stay inside this fixture, even when launched
# from an existing developer tmux session. Never inherit its active socket.
(root/'tmux').mkdir(mode=0o700)
env['TMUX_TMPDIR']=str(root/'tmux');env.pop('TMUX',None)
env['AGENTS_SERVER_INSTANCE']='default'  # Custom-root binding, with a private tmux socket directory.
if options.session_model or options.settings_update:env['AGENTSDOCK_RUST_SESSIONS']='1'
for key in ('ELECTRON_RUN_AS_NODE','ELECTRON_RENDERER_URL'):env.pop(key,None)
(root/'app/settings.json').write_text(json.dumps({'schemaVersion':2,'activeProfileId':'native-mail','profiles':[{'id':'native-mail','name':'Native Mail Test','nameSource':'custom','serverUrl':url,'serverUrls':[url],'serverSetupComplete':False,'createdAt':'2026-12-11T00:00:00Z','updatedAt':'2026-12-11T00:00:00Z'}]}))
def get(path,auth=True):
 req=urllib.request.Request(url+path,headers={'X-AgentsDock-Token':'synthetic-mail-token'} if auth else {})
 with urllib.request.urlopen(req,timeout=3) as response:return json.load(response)
def wait(fn,seconds=25):
 deadline=time.monotonic()+seconds;last=None
 while time.monotonic()<deadline:
  try:
   result=fn()
   if result:return result
  except Exception as error:last=error
  time.sleep(.15)
 raise RuntimeError(f'Condition not observed; last error {last}')
class CDP:
 def __init__(self,address):self.ws=connect(address);self.number=0
 def call(self,method,params=None):
  self.number+=1;number=self.number;self.ws.send(json.dumps({'id':number,'method':method,'params':params or {}}))
  while True:
   reply=json.loads(self.ws.recv(timeout=10))
   if reply.get('id')==number:
    if 'error' in reply:raise RuntimeError(reply['error'])
    return reply.get('result',{})
 def evaluate(self,expression):return self.call('Runtime.evaluate',{'expression':expression,'returnByValue':True})['result'].get('value')
 def click(self,expression):
  point=self.evaluate('(()=>{const e='+expression+';if(!e)return null;const r=e.getBoundingClientRect();return {x:r.x+r.width/2,y:r.y+r.height/2}})()')
  if not point:raise RuntimeError('Visible UI target missing')
  self.call('Input.dispatchMouseEvent',{'type':'mouseMoved',**point})
  for kind in ('mousePressed','mouseReleased'):self.call('Input.dispatchMouseEvent',{'type':kind,'button':'left','clickCount':1,**point})
 def button(self,label):return 'Array.from(document.querySelectorAll("button")).find(e=>e.textContent.trim()==='+json.dumps(label)+')'
try:
 os.umask(0o077)
 seed=subprocess.run([str(repo/'server/.venv/bin/python'),str(repo/'server/tests/native_cross_chat_app_seed.py')],env=env,capture_output=True,text=True,timeout=30)
 if seed.returncode:raise RuntimeError(seed.stderr)
 print(seed.stdout.strip(),flush=True)
 if options.startup_recovery:
  path=root/'state/sessions.json';records=json.loads(path.read_text())
  synthetic_goal={'threadId':'synthetic-unloaded','status':'active','objective':'Synthetic restart objective',
      'tokenBudget':None,'tokensUsed':120,'timeUsedSeconds':45,'createdAt':1797033600,'updatedAt':1797033600}
  records['recipient'].update(codex_thread_status={'type':'active'},codex_pending_interaction_count=9,codex_needs_user_action=True,
      codex_goal=synthetic_goal,_codex_token_usage_terminal={'stale':True},effort='EXTRA-HIGH')
  records['sender'].update(backend='claude',claude_pending_interaction_count=7,claude_needs_user_action=True)
  records['staged-import']={'id':'staged-import','backend':'codex','session_id':'synthetic-source','_fork_initializing':True,'_history_import_initializing':True}
  path.write_text(json.dumps(records))
  staged=root/'state/sessions/staged-import';staged.mkdir(parents=True);(staged/'synthetic-local-state').write_text('remove abandoned local import')
  source=root/'codex/synthetic-source.jsonl';source.parent.mkdir(exist_ok=True);source.write_bytes(b'{"synthetic":"provider source must survive"}\n')
 if options.registry_cleanup_fixture:
  path=root/'state/sessions.json';records=json.loads(path.read_text());records['cleanup-fixture']={'id':'cleanup-fixture','backend':'codex','provider_cross_chat_routes':[]};path.write_text(json.dumps(records))
  (root/'state/.native-registry-fixture').touch(mode=0o600)
  owned=root/'state/files/file_cleanup_fixture';owned.mkdir(mode=0o700);(owned/'meta.json').write_text(json.dumps({'session_id':'cleanup-fixture'}));(owned/'body').write_text('owned pending cleanup')
  for parent in (root/'state/sessions',root/'state/code_diffs'):
   target=parent/'cleanup-fixture';target.mkdir(parents=True,exist_ok=True);(target/'body').write_text('owned pending cleanup')
  subprocess.run([str(options.registry_cleanup_fixture.resolve()),str(root/'state'),'cleanup-fixture'],env={'PATH':'/nonexistent','HOME':str(root/'home')},capture_output=True,text=True,check=True,timeout=20)
  marker=root/'state/admin/session-cleanups.json';pending=marker.read_bytes();snapshot=path.read_bytes()
  assert 'cleanup-fixture' not in json.loads(snapshot) and owned.exists()
  for enabled in ('0','1'):
   refusal_env=dict(env)
   if enabled=='0':
    for flag in ('JOURNAL_SCAN','STORAGE','IDENTITY','LIFECYCLE','LEDGER','CROSS_CHAT','SESSIONS'):refusal_env['AGENTSDOCK_RUST_'+flag]='0'
    refusal_env['PYTHONPATH']=str(repo/'server')
   refused_log=(root/('cleanup-refused-'+enabled+'.log')).open('w');logs.append(refused_log)
   refused=subprocess.Popen([str(repo/'server/.venv/bin/python'),str(repo/'server/agent_server.py'),'serve','--bind','127.0.0.1','--port',str(server_port)],env=refusal_env,stdout=refused_log,stderr=refused_log,start_new_session=True);processes.append(refused)
   assert refused.wait(timeout=20)!=0
   assert 'Native session cleanup recovery' in (root/('cleanup-refused-'+enabled+'.log')).read_text()
   assert path.read_bytes()==snapshot and marker.read_bytes()==pending and (owned/'body').exists()
  recovery_log=(root/'cleanup-native-recovery.log').open('w');logs.append(recovery_log)
  recovering=subprocess.Popen([str(options.native_registry_binary.resolve()),'serve','--state-dir',str(root/'state'),'--port','0'],env={'PATH':'/nonexistent','HOME':str(root/'home'),'AGENTSDOCK_AGENT_TOKEN':'synthetic-cleanup-recovery-token'},stdout=subprocess.PIPE,stderr=recovery_log,text=True,start_new_session=True);processes.append(recovering);logs.append(recovering.stdout)
  wait(lambda:select.select([recovering.stdout],[],[],0)[0]);event=json.loads(recovering.stdout.readline());assert event['client_api_ready'] is False
  request=urllib.request.Request('http://'+event['address']+'/internal/native/v1/session-registry',headers={'X-AgentsDock-Token':'synthetic-cleanup-recovery-token'})
  with urllib.request.urlopen(request,timeout=3) as response:status=json.load(response)
  assert status['record_count']==len(records)-1 and status['pending_cleanup']==0
  assert not marker.exists() and not owned.exists()
  assert not (root/'state/sessions/cleanup-fixture').exists() and not (root/'state/code_diffs/cleanup-fixture').exists()
  assert path.read_bytes()==snapshot
  os.killpg(recovering.pid,signal.SIGTERM);assert recovering.wait(timeout=15)==0
  print('PASS: Source startup with native sessions off/on refused committed pending cleanup; interpreter-free startup replayed owned effects without rewriting the retired snapshot before app connection.',flush=True)
 if options.registry_recovery_fixture:
  (root/'state/.native-registry-fixture').touch(mode=0o600)
  subprocess.run([str(options.registry_recovery_fixture.resolve()),str(root/'state'),'recipient'],env={'PATH':'/nonexistent','HOME':str(root/'home')},capture_output=True,text=True,check=True,timeout=20)
  candidate=(root/'state/sessions.json').read_bytes()
  assert json.loads(candidate)['recipient']['provider_jobs_access']=='full'
  pending=root/'state/admin/session-transaction.json';intent=pending.read_bytes()
  refused_log=(root/'legacy-refused.log').open('w');logs.append(refused_log)
  refused=subprocess.Popen([str(repo/'server/.venv/bin/python'),str(repo/'server/agent_server.py'),'serve','--bind','127.0.0.1','--port',str(server_port)],env=env,stdout=refused_log,stderr=refused_log,start_new_session=True);processes.append(refused)
  assert refused.wait(timeout=20)!=0
  assert 'Native session transaction recovery is required' in (root/'legacy-refused.log').read_text()
  assert (root/'state/sessions.json').read_bytes()==candidate and pending.read_bytes()==intent
  recovery_log=(root/'native-recovery.log').open('w');logs.append(recovery_log)
  recovering=subprocess.Popen([str(options.native_registry_binary.resolve()),'serve','--state-dir',str(root/'state'),'--port','0'],env={'PATH':'/nonexistent','HOME':str(root/'home'),'AGENTSDOCK_AGENT_TOKEN':'synthetic-recovery-token'},stdout=subprocess.PIPE,stderr=recovery_log,text=True,start_new_session=True);processes.append(recovering);logs.append(recovering.stdout)
  wait(lambda:select.select([recovering.stdout],[],[],0)[0])
  event=json.loads(recovering.stdout.readline());assert event['client_api_ready'] is False
  request=urllib.request.Request('http://'+event['address']+'/internal/native/v1/session-registry',headers={'X-AgentsDock-Token':'synthetic-recovery-token'})
  with urllib.request.urlopen(request,timeout=3) as response:status=json.load(response)
  assert status['record_count']==len(json.loads(candidate)) and status['transaction_recovery_required'] is False
  assert json.loads((root/'state/sessions.json').read_text())['recipient']['provider_jobs_access']=='blocked'
  assert not pending.exists()
  os.killpg(recovering.pid,signal.SIGTERM);assert recovering.wait(timeout=15)==0
  print('PASS: Legacy startup refused an unresolved native permission grant; interpreter-free recovery restored blocked access before app connection.',flush=True)
 for name,command in [('server',[str(repo/'server/.venv/bin/python'),str(repo/'server/agent_server.py'),'serve','--bind','127.0.0.1','--port',str(server_port)]),('app',['xvfb-run','-a',str(repo/'electron/node_modules/electron/dist/electron'),str(repo/'electron/out/main/index.js'),'--no-sandbox','--remote-debugging-port='+str(debug_port),'--remote-allow-origins=*'])]:
  log=(root/(name+'.log')).open('w');logs.append(log)
  process=subprocess.Popen(command,env=env,stdout=log,stderr=log,start_new_session=True);processes.append(process)
  if name=='server':
   source_server=process
   wait(lambda:get('/api/health'))
   if options.startup_recovery:
    records=json.loads((root/'state/sessions.json').read_text())
    assert set(records)=={'sender','recipient'} and not (root/'state/sessions/staged-import').exists()
    assert (root/'codex/synthetic-source.jsonl').read_bytes()==b'{"synthetic":"provider source must survive"}\n'
    recipient=records['recipient'];sender=records['sender']
    assert recipient['codex_goal']=={**synthetic_goal,'status':'paused'}
    assert recipient['codex_thread_status']=={'type':'notLoaded'} and recipient['codex_pending_interaction_count']==0 and recipient['codex_needs_user_action'] is False
    assert '_codex_token_usage_terminal' not in recipient and recipient['effort']=='xhigh'
    assert sender['claude_pending_interaction_count']==0 and sender['claude_needs_user_action'] is False
 print('Isolated real server and native app started',flush=True)
 def tab():
  with urllib.request.urlopen(f'http://127.0.0.1:{debug_port}/json/list',timeout=2) as response:
   return next((t for t in json.load(response) if t['type']=='page' and t['url'].startswith('file:')),None)
 info=wait(tab);cdp=CDP(info['webSocketDebuggerUrl']);cdp.call('Runtime.enable')
 wait(lambda:cdp.evaluate('document.body.innerText.length>20'))
 wait(lambda:cdp.evaluate('Boolean('+cdp.button('Connect manually')+')'))
 text=cdp.evaluate('document.body.innerText');(root/'initial-ui.txt').write_text(text)
 cdp.click(cdp.button('Connect manually'))
 target='Array.from(document.querySelectorAll("input")).find(e=>e.type==="password" && /Token/.test(e.placeholder))'
 wait(lambda:cdp.evaluate('Boolean('+target+')'))
 cdp.click(target);cdp.call('Input.insertText',{'text':'synthetic-mail-token'});cdp.click(cdp.button('Connect'))
 wait(lambda:'Rust Mail Recipient' in cdp.evaluate('document.body.innerText'))
 if options.startup_recovery:
  assert cdp.evaluate('document.querySelectorAll(".session-row.action-needed").length===0')
 target='Array.from(document.querySelectorAll("button,[role=button]")).find(e=>e.textContent.trim().startsWith("Rust Mail Recipient"))'
 cdp.click(target)
 wait(lambda:cdp.evaluate('Boolean(document.querySelector(".chat-inbox-toggle"))'))
 time.sleep(1)
 print('Toggle geometry',cdp.evaluate('(()=>{const e=document.querySelector(".chat-inbox-toggle"),r=e.getBoundingClientRect();return {rect:{x:r.x,y:r.y,width:r.width,height:r.height},hit:document.elementFromPoint(r.x+r.width/2,r.y+r.height/2)?.outerHTML}})()'),flush=True)
 cdp.click('document.querySelector(".chat-inbox-toggle")')
 print('After toggle',cdp.evaluate('document.querySelector(".chat-inbox-toggle").getAttribute("aria-expanded")'),flush=True)
 wait(lambda:cdp.evaluate('Boolean(document.querySelector(".chat-inbox-messages"))'))
 assert 'Native Rust mailbox acceptance message.' in cdp.evaluate('document.querySelector(".chat-inbox-messages").innerText')
 page=get('/api/sessions/recipient/inbox');assert len(page['messages'])==1 and page['messages'][0]['state']=='unread'
 cdp.click('document.querySelector(".chat-inbox-toggle")');cdp.click('document.querySelector(".chat-inbox-toggle")')
 wait(lambda:cdp.evaluate('Boolean(document.querySelector(".chat-inbox-messages"))'))
 assert 'Native Rust mailbox acceptance message.' in cdp.evaluate('document.querySelector(".chat-inbox-messages").innerText')
 if options.session_model:
  sender='Array.from(document.querySelectorAll(".session-row")).find(e=>e.textContent.includes("Rust Mail Sender"))'
  cdp.click(sender)
  wait(lambda:cdp.evaluate('document.querySelector(".session-row.selected")?.textContent.includes("Rust Mail Sender")'))
  recipient='Array.from(document.querySelectorAll(".session-row")).find(e=>e.textContent.includes("Rust Mail Recipient"))'
  point=cdp.evaluate('(()=>{const e='+recipient+';const r=e.getBoundingClientRect();return {x:r.x+r.width/2,y:r.y+r.height/2}})()')
  for kind in ('mousePressed','mouseReleased'):cdp.call('Input.dispatchMouseEvent',{'type':kind,'button':'right','clickCount':1,**point})
  item='Array.from(document.querySelectorAll("[role=menuitem]")).find(e=>e.textContent.trim().toLowerCase()==="mark as unread")'
  wait(lambda:cdp.evaluate('Boolean('+item+')'))
  cdp.click(item)
  def recipient_record():return next(r for r in get('/api/sessions')['sessions'] if r['id']=='recipient')
  wait(lambda:recipient_record()['manual_unread'] is True)
  wait(lambda:cdp.evaluate('!document.querySelector("[role=menu]") && Array.from(document.querySelectorAll(".session-row")).some(e=>e.textContent.includes("Rust Mail Recipient") && e.classList.contains("unread"))'))
  cdp.click(recipient)
  wait(lambda:cdp.evaluate('document.querySelector(".session-row.selected")?.textContent.includes("Rust Mail Recipient")'))
  wait(lambda:recipient_record()['manual_unread'] is False)
  wait(lambda:cdp.evaluate('Boolean(document.querySelector(".chat-inbox-toggle"))'))
  wait(lambda:cdp.evaluate('document.querySelector(".chat-inbox-toggle")?.textContent.includes("1 unread")'))
  if cdp.evaluate('document.querySelector(".chat-inbox-toggle").getAttribute("aria-expanded")')!='true':cdp.click('document.querySelector(".chat-inbox-toggle")')
  wait(lambda:cdp.evaluate('Boolean(document.querySelector(".chat-inbox-messages"))'))
  # Drag the selected recipient above the sender with genuine pointer events.
  def row_point(title):return cdp.evaluate('(()=>{const e=Array.from(document.querySelectorAll(".session-row")).find(e=>e.textContent.includes('+json.dumps(title)+'));const r=e.getBoundingClientRect();return {x:r.x+r.width/2,y:r.y+r.height/2}})()')
  start,end=row_point('Rust Mail Recipient'),row_point('Rust Mail Sender')
  cdp.call('Input.dispatchMouseEvent',{'type':'mouseMoved',**start})
  cdp.call('Input.dispatchMouseEvent',{'type':'mousePressed','button':'left','buttons':1,'clickCount':1,**start})
  time.sleep(1.2)  # Also covers background-window timer throttling in offscreen runs.
  for ratio in (.15,.4,.7,1):
   cdp.call('Input.dispatchMouseEvent',{'type':'mouseMoved','button':'left','buttons':1,'x':start['x']+(end['x']-start['x'])*ratio,'y':start['y']+(end['y']-start['y'])*ratio-8})
   time.sleep(.08)
  # Re-enter the target from above so the displayed insertion marker is before.
  for y in (end['y']-50,end['y']-18):
   cdp.call('Input.dispatchMouseEvent',{'type':'mouseMoved','button':'left','buttons':1,'x':end['x'],'y':y})
   time.sleep(.2)
  cdp.call('Input.dispatchMouseEvent',{'type':'mouseReleased','button':'left','clickCount':1,'x':end['x'],'y':end['y']-18})
  time.sleep(.5)
  wait(lambda:[row['id'] for row in get('/api/sessions')['sessions']]==['recipient','sender'])
  print('PASS: Native session projections, unread/read and drag reorder used the real API.',flush=True)
 if options.startup_recovery:
  wait(lambda:'Goal paused' in cdp.evaluate('document.body.innerText'))
  assert 'Synthetic restart objective' in cdp.evaluate('document.body.innerText')
  assert 'NaN' not in cdp.evaluate('document.body.innerText')
 screenshot=cdp.call('Page.captureScreenshot',{'format':'png'})['data'];(root/'acceptance.png').write_bytes(base64.b64decode(screenshot))
 cdp.click('document.querySelector(".chat-inbox-message button.icon-button.danger")')
 wait(lambda:not get('/api/sessions/recipient/inbox')['messages'])
 wait(lambda:not cdp.evaluate('Boolean(document.querySelector(".chat-inbox-message"))'))
 incumbent=source_server
 assert incumbent.poll() is None
 os.killpg(incumbent.pid,signal.SIGTERM);incumbent.wait(timeout=15)
 restart_log=(root/'server-restart.log').open('w');logs.append(restart_log)
 restarted=subprocess.Popen([str(repo/'server/.venv/bin/python'),str(repo/'server/agent_server.py'),'serve','--bind','127.0.0.1','--port',str(server_port)],env=env,stdout=restart_log,stderr=restart_log,start_new_session=True);processes.append(restarted)
 wait(lambda:get('/api/health'))
 assert get('/api/sessions/recipient/inbox')['messages']==[]
 if options.session_model:
  assert [row['id'] for row in get('/api/sessions')['sessions']]==['recipient','sender']
  assert recipient_record()['manual_unread'] is False
  print('PASS: Native session order and read state survived server restart.',flush=True)
 wait(lambda:'WebSocket /api/sessions/recipient/events' in (root/'server-restart.log').read_text())
 if options.startup_recovery:
  records=json.loads((root/'state/sessions.json').read_text())
  assert records['recipient']['codex_goal']=={**synthetic_goal,'status':'paused'}
  assert cdp.evaluate('document.querySelectorAll(".session-row.action-needed").length===0')
  print('PASS: Native restart rules removed staged local history without touching its provider source, cleared stale Codex/Claude approval badges, paused the cached goal and retained it after real app navigation/restart.',flush=True)
 assert not cdp.evaluate('Boolean(document.querySelector(".chat-inbox-message"))')
 print('PASS: Native app opened inbox twice, preserved unread mail, deleted it through real HTTP, and source server restart retained deletion.',flush=True)
 if options.settings_update:
  def setting_record():return next(row for row in get('/api/sessions')['sessions'] if row['id']=='recipient')
  current_title='Rust Mail Recipient'
  def context_action(label):
   wait(lambda:not cdp.evaluate('Boolean(document.querySelector("[role=menu]"))'))
   expression='Array.from(document.querySelectorAll(".session-row")).find(e=>e.textContent.includes('+json.dumps(current_title)+'))'
   wait(lambda:cdp.evaluate('Boolean('+expression+')'))
   point=cdp.evaluate('(()=>{const r=('+expression+').getBoundingClientRect();return {x:r.x+r.width/2,y:r.y+r.height/2}})()')
   for kind in ('mousePressed','mouseReleased'):cdp.call('Input.dispatchMouseEvent',{'type':kind,'button':'right','clickCount':1,**point})
   item='Array.from(document.querySelectorAll("[role=menuitem]")).find(e=>e.textContent.trim().toLowerCase()==='+json.dumps(label.lower())+')'
   wait(lambda:cdp.evaluate('Boolean('+item+')'));cdp.click(item)
  for title in ('Native Updated Chat','Native Final Chat'):
   context_action('Rename Chat')
   target='document.querySelector("[role=dialog] .dialog-form input")'
   wait(lambda:cdp.evaluate('Boolean('+target+')'));cdp.click(target)
   for kind in ('keyDown','keyUp'):cdp.call('Input.dispatchKeyEvent',{'type':kind,'key':'a','code':'KeyA','windowsVirtualKeyCode':65,'modifiers':2})
   cdp.call('Input.insertText',{'text':title});cdp.click(cdp.button('Rename'))
   wait(lambda:setting_record()['title']==title)
   wait(lambda:not cdp.evaluate('Boolean(document.querySelector("[role=dialog]"))'))
   current_title=title
  context_action('Pin Chat');wait(lambda:setting_record()['pinned'] is True)
  context_action('Unpin Chat');wait(lambda:setting_record()['pinned'] is False)
  context_action('Archive Chat');wait(lambda:setting_record()['archived'] is True)
  archived='document.querySelector(".section-header button[aria-label=Archived]")'
  wait(lambda:cdp.evaluate('Boolean('+archived+')'))
  if cdp.evaluate('('+archived+').getAttribute("aria-expanded")')=='false':cdp.click(archived)
  context_action('Unarchive Chat');wait(lambda:setting_record()['archived'] is False)
  cdp.click('Array.from(document.querySelectorAll(".session-row")).find(e=>e.textContent.includes("Native Final Chat"))')
  jobs_button='Array.from(document.querySelectorAll("button")).find(e=>/scheduled.*jobs/i.test(e.getAttribute("aria-label") || e.getAttribute("title") || ""))'
  wait(lambda:cdp.evaluate('Boolean('+jobs_button+')'))
  cdp.click(jobs_button);wait(lambda:cdp.evaluate('Boolean(document.querySelector(".jobs-menu"))'))
  def access_button(label):return 'Array.from(document.querySelectorAll(".jobs-menu-access")).find(e=>e.textContent.trim()==='+json.dumps(label)+')'
  def assert_access(mode,label):
   wait(lambda:get('/api/sessions/recipient')['session']['provider_jobs_access']==mode)
   wait(lambda:cdp.evaluate('('+access_button(label)+').getAttribute("aria-pressed")==="true"'))
  cdp.click(access_button('Blocked'));assert_access('blocked','Blocked')
  sessions_path=root/'state/sessions.json';preserved_path=root/'sessions-before-write-failure.json'
  sessions_path.rename(preserved_path);sessions_path.mkdir(mode=0o700)
  try:
   cdp.click(access_button('Full access'))
   wait(lambda:'"PATCH /api/sessions/recipient HTTP/1.1" 500' in (root/'server-restart.log').read_text())
   assert_access('blocked','Blocked')
   wait(lambda:cdp.evaluate('Boolean(document.querySelector(".error-toast[role=alert]"))'))
   assert '500' in cdp.evaluate('document.querySelector(".error-toast").textContent')
   (root/'settings-write-failure.png').write_bytes(base64.b64decode(cdp.call('Page.captureScreenshot',{'format':'png'})['data']))
  finally:
   sessions_path.rmdir();preserved_path.replace(sessions_path)
  for label,mode in [('Full access','full'),('Read-only','read_only'),('Blocked','blocked')]:
   cdp.click(access_button(label));assert_access(mode,label)
  cdp.click(jobs_button)
  if cdp.evaluate('Boolean(document.querySelector(".error-toast button"))'):
   cdp.click('document.querySelector(".error-toast button")')
  wait(lambda:not cdp.evaluate('Boolean(document.querySelector(".error-toast"))'))
  saved=json.loads((root/'state/sessions.json').read_text())['recipient']
  assert saved['title']=='Native Final Chat' and saved['_title_source']=='manual'
  assert '_title_auto_value' not in saved and saved['pinned'] is False and saved['archived'] is False
  assert saved['provider_jobs_access']=='blocked'
  (root/'settings-acceptance.png').write_bytes(base64.b64decode(cdp.call('Page.captureScreenshot',{'format':'png'})['data']))
  os.killpg(restarted.pid,signal.SIGTERM)
  exit_code=restarted.wait(timeout=15)
  assert exit_code in (0,-signal.SIGTERM)
  assert 'Application shutdown complete.' in (root/'server-restart.log').read_text()
  settings_restart_log=(root/'settings-restart.log').open('w');logs.append(settings_restart_log)
  settings_server=subprocess.Popen([str(repo/'server/.venv/bin/python'),str(repo/'server/agent_server.py'),'serve','--bind','127.0.0.1','--port',str(server_port)],env=env,stdout=settings_restart_log,stderr=settings_restart_log,start_new_session=True);processes.append(settings_server)
  wait(lambda:get('/api/health'))
  assert setting_record()['title']=='Native Final Chat' and setting_record()['pinned'] is False and setting_record()['archived'] is False
  wait(lambda:'WebSocket /api/sessions/recipient/events' in (root/'settings-restart.log').read_text())
  wait(lambda:'Native Final Chat' in cdp.evaluate('document.body.innerText'))
  assert get('/api/sessions/recipient')['session']['provider_jobs_access']=='blocked'
  print('PASS: Native settings handled repeated rename, pin/unpin, archive/unarchive and job permissions; a real write failure kept permissions blocked, retry succeeded, and restart retained state.',flush=True)
 if options.creation:
  initial_ids={row['id'] for row in get('/api/sessions')['sessions']}
  count=len(initial_ids)
  new_button='Array.from(document.querySelectorAll("button")).find(e=>/^new chat$/i.test(e.getAttribute("aria-label") || e.getAttribute("title") || ""))'
  wait(lambda:cdp.evaluate('Boolean('+new_button+')'))
  active_server=settings_server if options.settings_update else restarted
  active_log=root/('settings-restart.log' if options.settings_update else 'server-restart.log')
  sessions_path=root/'state/sessions.json';preserved_path=root/'sessions-before-creation-failure.json'
  sessions_path.rename(preserved_path);sessions_path.mkdir(mode=0o700)
  try:
   cdp.click(new_button)
   wait(lambda:'"POST /api/sessions HTTP/1.1" 500' in active_log.read_text())
   wait(lambda:cdp.evaluate('Boolean(document.querySelector(".error-toast[role=alert]"))'))
   assert {row['id'] for row in get('/api/sessions')['sessions']}==initial_ids
   assert not list((root/'state/sessions').glob('sess_*'))
  finally:
   sessions_path.rmdir();preserved_path.replace(sessions_path)
  cdp.click('document.querySelector(".error-toast button")')
  created=[]
  for index,title in enumerate(('Native Created One','Native Created Two'),start=1):
   cdp.click(new_button)
   wait(lambda:len(get('/api/sessions')['sessions'])==count+index)
   wait(lambda:cdp.evaluate('document.querySelector(".session-row.selected")?.textContent.includes("New chat")'))
   rows=get('/api/sessions')['sessions'];sid=next(row['id'] for row in rows if row['id'] not in initial_ids|set(created))
   created.append(sid)
   row=json.loads(sessions_path.read_text())[sid]
   assert row['_title_source']=='placeholder' and row['_title_auto_value']=='New chat'
   assert row['provider_cross_chat_routes']==[] and row['provider_cross_chat_route_audit']==[]
   point=cdp.evaluate('(()=>{const r=document.querySelector(".session-row.selected").getBoundingClientRect();return {x:r.x+r.width/2,y:r.y+r.height/2}})()')
   for kind in ('mousePressed','mouseReleased'):cdp.call('Input.dispatchMouseEvent',{'type':kind,'button':'right','clickCount':1,**point})
   item='Array.from(document.querySelectorAll("[role=menuitem]")).find(e=>e.textContent.trim().toLowerCase()==="rename chat")'
   wait(lambda:cdp.evaluate('Boolean('+item+')'));cdp.click(item)
   target='document.querySelector("[role=dialog] .dialog-form input")'
   wait(lambda:cdp.evaluate('Boolean('+target+')'));cdp.click(target)
   for kind in ('keyDown','keyUp'):cdp.call('Input.dispatchKeyEvent',{'type':kind,'key':'a','code':'KeyA','windowsVirtualKeyCode':65,'modifiers':2})
   cdp.call('Input.insertText',{'text':title});cdp.click(cdp.button('Rename'))
   wait(lambda:any(row['id']==sid and row['title']==title for row in get('/api/sessions')['sessions']))
   wait(lambda:not cdp.evaluate('Boolean(document.querySelector("[role=dialog]"))'))
   events=get('/api/sessions/'+sid)['events']
   assert any(event.get('type')=='session_created' for event in events)
  assert not cdp.evaluate('Boolean(document.querySelector(".error-toast"))')
  (root/'creation-acceptance.png').write_bytes(base64.b64decode(cdp.call('Page.captureScreenshot',{'format':'png'})['data']))
  os.killpg(active_server.pid,signal.SIGTERM);assert active_server.wait(timeout=15) in (0,-signal.SIGTERM)
  creation_log=(root/'creation-restart.log').open('w');logs.append(creation_log)
  creation_server=subprocess.Popen([str(repo/'server/.venv/bin/python'),str(repo/'server/agent_server.py'),'serve','--bind','127.0.0.1','--port',str(server_port)],env=env,stdout=creation_log,stderr=creation_log,start_new_session=True);processes.append(creation_server)
  wait(lambda:get('/api/health'))
  assert len(get('/api/sessions')['sessions'])==count+2
  assert [get('/api/sessions/'+sid)['session']['title'] for sid in created]==['Native Created One','Native Created Two']
  wait(lambda:'WebSocket /api/sessions/'+created[-1]+'/events' in (root/'creation-restart.log').read_text())
  wait(lambda:'Native Created Two' in cdp.evaluate('document.body.innerText'))
  print('PASS: Real desktop creation rejected a failed save with no retained record, retried twice through native rules, emitted creation events and retained both chats after restart.',flush=True)
 if options.deletion:
  files_root=root/'state/files'
  for file_id,owner in [('file_native_deleted','sender'),('file_native_peer','recipient')]:
   entry=files_root/file_id;entry.mkdir(mode=0o700)
   (entry/'body').write_text('synthetic '+owner)
   (entry/'meta.json').write_text(json.dumps({'id':file_id,'session_id':owner,'name':'synthetic.txt','size':16,'content_type':'text/plain'}))
  outside=root/'cleanup-outside';outside.mkdir();(outside/'keep').write_text('preserve outside')
  (files_root/'outside-link').symlink_to(outside,target_is_directory=True)
  (files_root/'file_native_deleted/external-link').symlink_to(outside,target_is_directory=True)
  for parent in (root/'state/sessions',root/'state/code_diffs'):
   path=parent/'sender';path.mkdir(parents=True,exist_ok=True);(path/'synthetic-owned').write_text('remove with sender')
  def confirm_delete(title):
   wait(lambda:not cdp.evaluate('Boolean(document.querySelector("[role=dialog]"))'))
   target='Array.from(document.querySelectorAll(".session-row")).find(e=>e.textContent.includes('+json.dumps(title)+'))'
   wait(lambda:cdp.evaluate('Boolean('+target+')'))
   point=cdp.evaluate('(()=>{const r=('+target+').getBoundingClientRect();return {x:r.x+r.width/2,y:r.y+r.height/2}})()')
   for kind in ('mousePressed','mouseReleased'):cdp.call('Input.dispatchMouseEvent',{'type':kind,'button':'right','clickCount':1,**point})
   item='Array.from(document.querySelectorAll("[role=menuitem]")).find(e=>e.textContent.trim().toLowerCase()==="delete from agentsdock")'
   wait(lambda:cdp.evaluate('Boolean('+item+')'));cdp.click(item)
   wait(lambda:cdp.evaluate('Boolean(document.querySelector("[role=dialog] .danger-button"))'))
  confirm_delete('Rust Mail Sender')
  snapshot_path=root/'state/sessions.json';preserved=root/'sessions-before-delete-failure.json'
  snapshot_path.rename(preserved);snapshot_path.mkdir(mode=0o700)
  try:
   cdp.click('document.querySelector("[role=dialog] .danger-button")')
   wait(lambda:'"DELETE /api/sessions/sender HTTP/1.1" 500' in (root/'creation-restart.log').read_text())
   wait(lambda:cdp.evaluate('Boolean(document.querySelector(".error-toast[role=alert]"))'))
   assert any(row['id']=='sender' for row in get('/api/sessions')['sessions'])
   assert (files_root/'file_native_deleted/body').exists() and (root/'state/sessions/sender/synthetic-owned').exists()
   assert get('/api/sessions/recipient/agent-handoff-routes?unlimited_routes=true')['routes']
   (root/'deletion-write-failure.png').write_bytes(base64.b64decode(cdp.call('Page.captureScreenshot',{'format':'png'})['data']))
  finally:
   snapshot_path.rmdir();preserved.replace(snapshot_path)
  cdp.click('document.querySelector(".error-toast button")')
  wait(lambda:not cdp.evaluate('Boolean(document.querySelector(".error-toast"))'))
  if cdp.evaluate('Boolean(document.querySelector("[role=dialog] .quiet-button"))'):
   cdp.click('document.querySelector("[role=dialog] .quiet-button")')
  confirm_delete('Rust Mail Sender')
  wait(lambda:cdp.evaluate('!document.querySelector("[role=dialog] .danger-button").disabled'))
  cdp.click('document.querySelector("[role=dialog] .danger-button")')
  wait(lambda:not any(row['id']=='sender' for row in get('/api/sessions')['sessions']))
  wait(lambda:not cdp.evaluate('Boolean(document.querySelector("[role=dialog]"))'))
  assert not (files_root/'file_native_deleted').exists()
  assert not (root/'state/sessions/sender').exists() and not (root/'state/code_diffs/sender').exists()
  assert (files_root/'file_native_peer/body').read_text()=='synthetic recipient'
  assert (outside/'keep').read_text()=='preserve outside' and (files_root/'outside-link').is_symlink()
  records=json.loads(snapshot_path.read_text());recipient=records['recipient']
  assert recipient['provider_cross_chat_routes']==[]
  assert 'route_'+'2'*32 in recipient['_revoked_provider_cross_chat_route_ids']
  assert recipient['provider_cross_chat_route_audit'][-1]['event']=='deleted'
  confirm_delete('Native Created One');cdp.click('document.querySelector("[role=dialog] .danger-button")')
  wait(lambda:not any(row['id']==created[0] for row in get('/api/sessions')['sessions']))
  wait(lambda:not cdp.evaluate('Boolean(document.querySelector("[role=dialog]"))'))
  assert not (root/'state/sessions'/created[0]).exists()
  assert not cdp.evaluate('Boolean(document.querySelector(".error-toast"))')
  (root/'deletion-acceptance.png').write_bytes(base64.b64decode(cdp.call('Page.captureScreenshot',{'format':'png'})['data']))
  os.killpg(creation_server.pid,signal.SIGTERM);assert creation_server.wait(timeout=15) in (0,-signal.SIGTERM)
  deletion_log=(root/'deletion-restart.log').open('w');logs.append(deletion_log)
  deletion_server=subprocess.Popen([str(repo/'server/.venv/bin/python'),str(repo/'server/agent_server.py'),'serve','--bind','127.0.0.1','--port',str(server_port)],env=env,stdout=deletion_log,stderr=deletion_log,start_new_session=True);processes.append(deletion_server)
  wait(lambda:get('/api/health'))
  assert len(get('/api/sessions')['sessions'])==2
  assert get('/api/sessions/recipient/agent-handoff-routes?unlimited_routes=true')['routes']==[]
  assert (files_root/'file_native_peer/body').read_text()=='synthetic recipient'
  wait(lambda:'WebSocket /api/sessions/'+created[-1]+'/events' in (root/'deletion-restart.log').read_text())
  wait(lambda:'Native Created Two' in cdp.evaluate('document.body.innerText'))
  assert not cdp.evaluate('Array.from(document.querySelectorAll(".session-row")).some(e=>e.textContent.includes("Rust Mail Sender") || e.textContent.includes("Native Created One"))')
  print('PASS: Real desktop deletion failed safely before file cleanup, retried and retired the exact reciprocal grant, removed only owned trees/files, preserved other chats/symlink targets, repeated deletion and retained state across restart.',flush=True)
 if options.native_registry_binary:
  native_state=root/'native-registry-state';native_state.mkdir(mode=0o700)
  snapshot=(root/'state/sessions.json').read_bytes()
  (native_state/'sessions.json').write_bytes(snapshot)
  native_log=(root/'native-registry.log').open('w');logs.append(native_log)
  native=subprocess.Popen([str(options.native_registry_binary.resolve()),'serve','--state-dir',str(native_state),'--port','0'],env={'PATH':'/nonexistent','HOME':str(root/'home'),'AGENTSDOCK_AGENT_TOKEN':'synthetic-native-registry-secret'},stdout=subprocess.PIPE,stderr=native_log,text=True,start_new_session=True)
  processes.append(native);logs.append(native.stdout)
  wait(lambda:select.select([native.stdout],[],[],0)[0])
  event=json.loads(native.stdout.readline())
  assert event['client_api_ready'] is False
  request=urllib.request.Request('http://'+event['address']+'/internal/native/v1/session-registry',headers={'X-AgentsDock-Token':'synthetic-native-registry-secret'})
  with urllib.request.urlopen(request,timeout=3) as response:status=json.load(response)
  assert status['record_count']==len(json.loads(snapshot))
  assert status['writes']==0 and status['client_api_ready'] is False
  os.killpg(native.pid,signal.SIGTERM);assert native.wait(timeout=15)==0
  assert (native_state/'sessions.json').read_bytes()==snapshot
  print('PASS: Independent Rust process loaded an unchanged copy of the actual app snapshot. UI cutover to that registry remains pending.',flush=True)
 cdp.ws.close()
finally:
 if 'cdp' in locals():
  with suppress(Exception):
   (root/'final-ui.png').write_bytes(base64.b64decode(cdp.call('Page.captureScreenshot',{'format':'png'})['data']))
 for process in reversed(processes):
  if process.poll() is None:
   os.killpg(process.pid,signal.SIGTERM)
   try:process.wait(timeout=15)
   except subprocess.TimeoutExpired:os.killpg(process.pid,signal.SIGKILL);process.wait(timeout=5)
 for log in logs:log.close()
 print('Owned app/server processes stopped; synthetic evidence directory:',root,flush=True)
