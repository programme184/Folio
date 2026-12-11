"""Opt-in offscreen desktop acceptance on exclusively disposable app/server state.

Build the Electron source first. Run with --native-pythonpath pointing to the
built/installed extension directory. Evidence is synthetic and retained in the
printed temporary directory; no installed app or user service is touched.
"""
import argparse,base64,json,os,signal,socket,subprocess,tempfile,time,urllib.request
from pathlib import Path
from websockets.sync.client import connect
parser=argparse.ArgumentParser(description=__doc__)
parser.add_argument('--native-pythonpath',type=Path,required=True)
options=parser.parse_args()
repo=Path(__file__).resolve().parents[2]
root=Path(tempfile.mkdtemp(prefix='agentsdock-native-mail-app-'))
(root/'.native-acceptance-fixture').touch(mode=0o600)
(root/'home').mkdir(mode=0o700);(root/'app').mkdir();processes=[];logs=[]
def port():
 with socket.socket() as sock:sock.bind(('127.0.0.1',0));return sock.getsockname()[1]
server_port,debug_port=port(),port();url=f'http://127.0.0.1:{server_port}'
env={**os.environ,'HOME':str(root/'home'),'XDG_CONFIG_HOME':str(root/'config-home'),'XDG_DATA_HOME':str(root/'data-home'),'XDG_CACHE_HOME':str(root/'cache-home'),'AGENTSDOCK_STATE_DIR':str(root/'state'),'AGENTS_SERVER_CONFIG_DIR':str(root/'server-config'),'CODEX_SESSIONS_ROOT':str(root/'codex'),'CLAUDE_PROJECTS_ROOT':str(root/'claude'),'PYTHONPATH':str(options.native_pythonpath.resolve())+':'+str(repo/'server'),'AGENTSDOCK_NATIVE_ACCEPTANCE_FIXTURE_ROOT':str(root),'AGENTSDOCK_RUST_CROSS_CHAT':'1','AGENTSDOCK_AGENT_TOKEN':'synthetic-mail-token','AGENTSDOCK_TEAM_HUB_MODE':'disabled','AGENTSDOCK_USER_DATA':str(root/'app'),'AGENTSDOCK_DISABLE_LOCAL_SERVER_DISCOVERY':'1','AGENTSDOCK_DISABLE_ANALYTICS':'1'}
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
 for name,command in [('server',[str(repo/'server/.venv/bin/python'),str(repo/'server/agent_server.py'),'serve','--bind','127.0.0.1','--port',str(server_port)]),('app',['xvfb-run','-a',str(repo/'electron/node_modules/electron/dist/electron'),str(repo/'electron/out/main/index.js'),'--no-sandbox','--remote-debugging-port='+str(debug_port),'--remote-allow-origins=*'])]:
  log=(root/(name+'.log')).open('w');logs.append(log)
  process=subprocess.Popen(command,env=env,stdout=log,stderr=log,start_new_session=True);processes.append(process)
  if name=='server':wait(lambda:get('/api/health'))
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
 screenshot=cdp.call('Page.captureScreenshot',{'format':'png'})['data'];(root/'acceptance.png').write_bytes(base64.b64decode(screenshot))
 cdp.click('document.querySelector(".chat-inbox-message button.icon-button.danger")')
 wait(lambda:not get('/api/sessions/recipient/inbox')['messages'])
 wait(lambda:not cdp.evaluate('Boolean(document.querySelector(".chat-inbox-message"))'))
 incumbent=processes[0];os.killpg(incumbent.pid,signal.SIGTERM);incumbent.wait(timeout=15)
 restart_log=(root/'server-restart.log').open('w');logs.append(restart_log)
 restarted=subprocess.Popen([str(repo/'server/.venv/bin/python'),str(repo/'server/agent_server.py'),'serve','--bind','127.0.0.1','--port',str(server_port)],env=env,stdout=restart_log,stderr=restart_log,start_new_session=True);processes.append(restarted)
 wait(lambda:get('/api/health'))
 assert get('/api/sessions/recipient/inbox')['messages']==[]
 wait(lambda:'WebSocket /api/sessions/recipient/events' in (root/'server-restart.log').read_text())
 assert not cdp.evaluate('Boolean(document.querySelector(".chat-inbox-message"))')
 print('PASS: Native app opened inbox twice, preserved unread mail, deleted it through real HTTP, and source server restart retained deletion.',flush=True)
 cdp.ws.close()
finally:
 for process in reversed(processes):
  if process.poll() is None:
   os.killpg(process.pid,signal.SIGTERM)
   try:process.wait(timeout=15)
   except subprocess.TimeoutExpired:os.killpg(process.pid,signal.SIGKILL);process.wait(timeout=5)
 for log in logs:log.close()
 print('Owned app/server processes stopped; synthetic evidence directory:',root,flush=True)
