// Disposable native Windows smoke test. Use an actual codex.exe, an empty
// CODEX_HOME and a loopback Responses endpoint. No existing profile or key.
import assert from 'node:assert/strict'
import { spawn } from 'node:child_process'
import { createServer, request } from 'node:http'
import { once } from 'node:events'
import { createHash,randomUUID } from 'node:crypto'
import { mkdir, mkdtemp, stat, rm, writeFile, readFile } from 'node:fs/promises'
import { DatabaseSync } from 'node:sqlite'
import { join, resolve } from 'node:path'
import { tmpdir } from 'node:os'
import { createInterface } from 'node:readline'
import { setTimeout as sleep } from 'node:timers/promises'

async function discoveryFixture(root,home,cwd,call,list) {
  const save=async(path,data)=>{
    await mkdir(join(path,'..'),{recursive:true})
    await writeFile(path,Array.isArray(data)?data.map(v=>JSON.stringify(v)).join('\n')+'\n':typeof data==='string'?data:JSON.stringify(data),{mode:0o600})
  }
  const registry=join(root,'.config','agents-server-manager','instances.json')
  await save(registry,{version:1,instances:{offline:{status:'installed'}}})
  await save(join(root,'.agentsdock-instances','offline','sessions.json'),{chat:{backend:'claude',codex_thread_id:'parked'}})
  const meta=(id,extra={})=>({type:'session_meta',payload:{id,cwd,...extra}})
  const rollout=name=>join(root,'qa-rollouts','2026',name+'.jsonl')
  await save(rollout('visible'),[meta('manual',{forked_from_id:'other'}),
    {type:'event_msg',payload:{type:'user_message',message:'My question'}},
    {type:'response_item',payload:{type:'message',role:'user',content:[{type:'input_text',text:'My question'}]}},
    {type:'response_item',payload:{type:'reasoning',encrypted_content:'private'}},
    {type:'response_item',payload:{type:'message',role:'assistant',phase:'commentary',content:[{type:'output_text',text:'Working'}]}},
    {type:'event_msg',payload:{type:'agent_message',message:'Completed',phase:'final_answer'}}])
  await save(rollout('child'),[meta('child',{source:{subAgent:{}}})])
  await save(rollout('parked'),[meta('parked')])
  await save(rollout('unfinished'),JSON.stringify(meta('incomplete')))
  await save(join(home,'session_index.jsonl'),[{id:'manual',thread_name:'项目  规划'}])
  const user={type:'user',cwd,message:{content:'[AgentsDock context]\nprivate\n[End AgentsDock context]\n\nuser message'}}
  await save(join(home,'projects','p','visible.jsonl'),[user,{type:'custom-title',sessionId:'visible',customTitle:'Claude title'}])
  await save(join(home,'projects','p','side.jsonl'),[user,{...user,isSidechain:true}])
  const hash=algo=>createHash(algo).update(cwd).digest('hex')
  const cursor=join(root,'.cursor','chats',hash('md5'),'cursor-test')
  await save(join(cursor,'meta.json'),{schemaVersion:1,hasConversation:true,cwd})
  const db=new DatabaseSync(join(cursor,'store.db'))
  try{
    db.exec('CREATE TABLE meta(key TEXT PRIMARY KEY,value TEXT)')
    db.prepare("INSERT INTO meta VALUES('0',?)").run(Buffer.from(JSON.stringify({agentId:'cursor-test',name:'New Agent'})).toString('hex'))
  }finally{db.close()}
  await save(join(root,'.cursor-data','projects',cwd.replace(/[^a-zA-Z0-9]+/g,'-').replace(/^-|-$/g,''),'agent-transcripts','cursor-test','cursor-test.jsonl'),
    [{role:'user',message:{content:[{type:'text',text:'<user_query>Cursor question</user_query>'}]}}])
  const project=join(root,'.gemini','tmp','p')
  await save(join(project,'.project_root'),cwd)
  const sessionId=randomUUID()
  const gemini=[{sessionId,projectHash:hash('sha256')},{id:'old',type:'user',content:'discard'},{$rewindTo:'old'},
    {id:'u',type:'user',content:'draft'},{$patch:{id:'u',content:'Gemini question'}},{id:'answer',type:'gemini',content:'ok'}]
  await save(join(project,'chats','session-main.jsonl'),gemini)
  await call('local-sessions?limit=501','GET',undefined,422)
  assert.equal((await list(1)).length,1)
  const labels=rows=>Object.fromEntries(rows.map(r=>[r.backend,r.label]))
  const normal=await list(500)
  assert.equal(normal.length,2)
  assert.deepEqual(labels(normal),{claude:'Claude title',codex:'项目 规划'})
  const all=await list(500,true,true)
  assert.equal(all.length,4)
  assert.ok(all.every(row=>row.cwd===cwd))
  assert.deepEqual(labels(all),{...labels(normal),cursor:'Cursor question',gemini:'Gemini question'})
  await save(join(project,'chats','session-copy.jsonl'),gemini)
  assert.equal((await list(500,false,true)).length,2)
  await save(registry,'{')
  await call('local-sessions','GET',undefined,503)
  await save(registry,{version:1,instances:{offline:{status:'installed'}}})
  await rm(join(project,'chats','session-copy.jsonl'))
  console.log('Desktop native discovery passed: four providers, ownership, rewind, duplicates and malformed registry')
  return all
}

export async function exerciseCodex(binary,cli,checkClient,checkInbox,checkProviders,checkDiscovery) {
assert.ok(binary && cli, 'Pass paths to agentsd.exe and codex.exe')
const root = await mkdtemp(join(tmpdir(), 'folio-codex-'))
const home = join(root, '.codex')
const cwd = join(root, '测试项目')
const token = randomUUID()
const key = 'test-' + randomUUID()
let observeFile=false,commandRejected=false
let mcpStep=0, foundRoute=false, mcpTool, sender, reads=0
let scopedTools, scopedOutputs=[]
let editFixture=false
const sendArgs={helper:'chats',arguments:['send','--route','route_'+'1'.repeat(32),'--idempotency-key','send_test_1','--message-stdin'],stdin:'Native mailbox 测试'}
let held = 0, holdSide = false, sawAttachment = false
let seeds=[]
const endpoint = createServer(async (req, res) => {
  if(req.url.startsWith('/fixture/')){
    const url=new URL(req.url,'http://localhost')
    const backend=url.pathname.split('/')[2]
    const gemini=backend==='gemini'
    const header=gemini?'x-goog-api-key':backend==='claude'?'x-api-key':'authorization'
    const expected=backend==='opencode'?'Bearer '+key:key
    if(req.headers[header]!==expected&&!(backend==='opencode'&&req.method==='GET'))return res.writeHead(401).end()
    res.setHeader('Content-Type','application/json')
    if(req.method==='GET'){
      if(gemini){
        if(url.searchParams.has('pageToken'))return res.end(JSON.stringify({models:[{name:'models/beta',supportedGenerationMethods:['generateContent']}]}))
        return res.end(JSON.stringify({models:['alpha','alpha-tts','lyria-a',key].map(id=>({name:'models/'+id,supportedGenerationMethods:['generateContent']})),nextPageToken:'next'}))
      }
      return res.end(JSON.stringify({data:[{id:'alpha'},{id:'beta'},{id:'sensitive',display_name:key}]}))
    }
    let payload=''
    for await(const chunk of req)payload+=chunk
    const body=JSON.parse(payload)
    if(body.model==='missing'||url.pathname.includes('/missing:'))return res.writeHead(404).end()
    if(body.tools||payload.includes(key))return res.writeHead(400).end()
    if(url.pathname.endsWith('/messages')&&body.max_tokens===256&&req.headers['anthropic-version']==='2023-06-01')
      return res.end(JSON.stringify({type:'message',content:[{type:'text',text:'OK'}]}))
    if(url.pathname.endsWith('/chat/completions')&&body.max_tokens===256)
      return res.end(JSON.stringify({choices:[{message:{content:'OK'}}]}))
    if(url.pathname.endsWith('/responses')&&body.max_output_tokens===256&&body.store===false)
      return res.end(JSON.stringify({status:'completed',output:[{content:[{type:'output_text',text:'OK'}]}]}))
    if(gemini&&url.pathname.endsWith(':generateContent')&&body.generationConfig.maxOutputTokens===256)
      return res.end(JSON.stringify({candidates:[{content:{parts:[{text:'OK'}]}}]}))
    return res.writeHead(400).end()
  }
  if (req.headers.authorization !== 'Bearer ' + key) return res.writeHead(401).end()
  if (req.url === '/v1/models') {
    res.setHeader('Content-Type', 'application/json')
    return res.end(JSON.stringify({object:'list',data:[{id:'gpt-5.5',object:'model'}]}))
  }
  if (req.url !== '/v1/responses') return res.writeHead(404).end()
  if (req.method !== 'POST') return res.writeHead(426).end()
  let payload=''
  req.setEncoding('utf8')
  for await (const chunk of req) payload+=chunk
  if(payload.includes('[Attached files]') && payload.includes('资料.txt')) sawAttachment=true
  if(process.env.QA_ROTATE_ONLY)seeds=JSON.parse(payload).input.filter(e=>e.role==='developer'&&JSON.stringify(e).includes('[AgentsDock memory fork]')).map(e=>JSON.stringify(e))
  if (++held <= 2 || holdSide || (process.env.QA_GOALS_ONLY && held>4)) return // hold subsequent autonomous turns
  if(payload.includes('inspect observed')){
    commandRejected ||= JSON.parse(payload).input?.some(i=>i.type==='function_call_output'&&typeof i.output==='string'&&i.output.includes('Rejected('))
  }
  let item = {type:'message',id:'msg_' + randomUUID(),role:'assistant',phase:'final_answer',
    content:[{type:'output_text',text:'WINDOWS_NATIVE_OK'}]}
  if(process.env.QA_REVIEW_ONLY&&held===4){
    item.content[0].text=JSON.stringify({findings:[],overall_correctness:'patch is correct',overall_explanation:'QA_REVIEW_OK',overall_confidence_score:0.99})
  }
  if(process.env.QA_MAIL_REPLY && payload.includes('Paired chat question.')){
    assert.ok(payload.includes('QUESTION_FIXTURE') && !payload.includes(sendArgs.stdin))
    item.content[0].text='RESPONSE_FIXTURE'
  }else if(mcpStep===1||mcpStep===-1){
    const data=JSON.parse(payload)
    const tools=data.tools.concat(data.input.flatMap(i=>i.tools||[]))
    const tool=tools.find(t=>t.name?.includes('agentsdock'))
    if(!tool && mcpStep===1){
      mcpStep=-1
      item={type:'tool_search_call',execution:'client',status:'completed',id:'ts_'+randomUUID(),call_id:'call_'+randomUUID(),arguments:{query:'chats agentsdock'}}
    }
    if(tool){
      mcpStep=2
      mcpTool=tool.type==='namespace'?{namespace:tool.name,name:'run'}:{name:tool.name}
      item={type:'function_call',id:'fc_'+randomUUID(),call_id:'call_'+randomUUID(),
        ...mcpTool,
        arguments:JSON.stringify(scopedTools?.shift()??{helper:'chats',arguments:[sender?'inbox':'list']})}
    }
  }else if(mcpStep===2&&scopedTools){
    const output=JSON.parse(payload).input.filter(i=>i.type==='function_call_output').at(-1)
    scopedOutputs.push(JSON.stringify(output?.output??''))
    if(scopedTools.length)item={type:'function_call',id:'fc_'+randomUUID(),call_id:'call_'+randomUUID(),
      ...mcpTool,arguments:JSON.stringify(scopedTools.shift())}
    else {scopedTools=undefined;mcpStep=0}
  }else if(mcpStep===2){
    foundRoute=JSON.parse(payload).input.some(i=>i.type==='function_call_output'&&JSON.stringify(i.output).includes(sender||'route_'+'1'.repeat(32)))
    if(foundRoute)item={type:'function_call',id:'fc_'+randomUUID(),call_id:'call_'+randomUUID(),...mcpTool,
      arguments:JSON.stringify(sender?{helper:'chats',arguments:['read','--sender',sender,'--request-id','read_test_1']}:sendArgs)}
    mcpStep++
  }else if(mcpStep===3||mcpStep===4){
    const last=JSON.parse(payload).input.filter(i=>i.type==='function_call_output').at(-1)
    if(sender&&JSON.stringify(last?.output||'').includes('Native mailbox 测试'))reads++
    if(mcpStep===3)item={type:'function_call',id:'fc_'+randomUUID(),call_id:'call_'+randomUUID(),...mcpTool,
      arguments:JSON.stringify(sender?{helper:'chats',arguments:['read','--sender',sender,'--request-id','read_test_1']}:sendArgs)}
    mcpStep++
  }
  if(editFixture){
    editFixture=false
    const input='*** Begin Patch\n*** Add File: scoped-edit.txt\n+workspace fixture\n*** End Patch'
    const patch=JSON.parse(payload).tools.find(t=>t.name==='apply_patch')
    if(patch?.type==='custom')item={type:'custom_tool_call',name:'apply_patch',call_id:'call_'+randomUUID(),id:'ctc_'+randomUUID(),input}
    else item={type:'function_call',name:'apply_patch',call_id:'call_'+randomUUID(),id:'fc_'+randomUUID(),arguments:JSON.stringify({input})}
  }
  if(observeFile){
    const useExec=JSON.parse(payload).tools?.some(t=>t.name==='exec_command')
    observeFile=false
    // Simulate a concurrent editor while the actual Codex CLI reads the file.
    await writeFile(join(cwd,'observed.txt'),'updated\n')
    await writeFile(join(cwd,'.ignored.txt'),'ignore')
    item={type:'function_call',id:'fc_'+randomUUID(),call_id:'call_'+randomUUID(),
      name:useExec?'exec_command':'shell_command',arguments:JSON.stringify({[useExec?'cmd':'command']:process.platform==='win32'?'Get-Content observed.txt':'cat observed.txt'})}
  }
  const id = 'resp_' + randomUUID()
  res.writeHead(200, {'Content-Type':'text/event-stream'})
  for (const event of [{type:'response.created',response:{id}}, {type:'response.output_item.added',output_index:0,item:{...item,content:[],arguments:''}}, {type:'response.output_item.done',output_index:0,item},
    {type:'response.completed',response:{id,status:'completed',output:[item],
      ...(process.env.QA_AUTO&&held===5?{usage:{input_tokens:289000,output_tokens:1000,total_tokens:290000}}:
          process.env.QA_COMPACT_ONLY&&held<=4?{usage:{input_tokens:16000,output_tokens:1000,total_tokens:17000}}:
          process.env.QA_COMPACT_ONLY?{usage:{input_tokens:1200,output_tokens:100,total_tokens:1300}}:{})}}]) {
    res.write('event: ' + event.type + '\ndata: ' + JSON.stringify(event) + '\n\n')
  }
  res.end()
})
let child
async function stopServer() {
  if (child && child.exitCode === null && child.signalCode === null) {
    const exited = once(child, 'exit')
    child.kill()
    await exited
  }
}
async function startServer(replies=!!process.env.QA_MAIL_REPLY) {
  child = spawn(resolve(binary), ['serve', '--bind', '127.0.0.1', '--port', '0', '--state-dir', join(root, 'state'),
    '--codex-home', home, '--codex-bin', resolve(cli)], {
    cwd, windowsHide: true, stdio: ['ignore', 'pipe', 'inherit'],
    env: { ...process.env, AGENTSDOCK_AGENT_TOKEN: token, AGENTSDOCK_NATIVE_DESKTOP_PREVIEW: '1',
      AGENTSDOCK_NATIVE_INBOX_REPLIES:replies?'1':'0',
      AGENTSDOCK_WINDOWS_WORKSPACE_PREVIEW:'1',AGENTSDOCK_HISTORY_IMPORT_LIMIT:process.env.QA_HISTORY_ONLY?'3':'400',
      USERPROFILE:root,HOME:root,CLAUDE_PROJECTS_ROOT:join(home,'projects'),
      // Discovery uses synthetic transcripts. On restart inspect the CLI's actual isolated rollouts.
      CODEX_SESSIONS_ROOT:process.env.QA_ROTATE_ONLY&&held>0?join(home,'sessions'):join(root,'qa-rollouts'),
      GEMINI_CLI_HOME:root,CURSOR_CONFIG_DIR:join(root,'.cursor'),CURSOR_DATA_DIR:join(root,'.cursor-data'),
      CLAUDE_CONFIG_DIR:home,ANTHROPIC_API_KEY:'',ANTHROPIC_AUTH_TOKEN:'',CLAUDE_CODE_OAUTH_TOKEN:'',
      CLAUDE_CODE_USE_BEDROCK:'',CLAUDE_CODE_USE_VERTEX:'',CLAUDE_CODE_USE_FOUNDRY:'',
      CURSOR_API_KEY:'',CURSOR_BIN:process.env.QA_CURSOR_FIXTURE||join(root,'missing-cursor'),
      AGENTSDOCK_NATIVE_PLAIN_CODEX_SEND: '1', NO_PROXY: '127.0.0.1,localhost' }
  })
  const lines = createInterface({input: child.stdout})
  const {address} = JSON.parse((await lines[Symbol.asyncIterator]().next()).value)
  assert.match(address, /^127\.0\.0\.1:\d+$/)
  return address
}
try {
  endpoint.listen(0,'127.0.0.1')
  await once(endpoint,'listening')
  const base_url = 'http://127.0.0.1:' + endpoint.address().port + '/v1'
  await mkdir(home)
  await writeFile(join(home,'.claude.json'),JSON.stringify({oauthAccount:{emailAddress:'local@example.invalid'}}),{mode:0o600})
  await writeFile(join(home,'.credentials.json'),JSON.stringify({claudeAiOauth:{accessToken:key,subscriptionType:'qa'}}),{mode:0o600})
  await mkdir(cwd)
  const skillRoot=join(home,'skills','folio-qa')
  await mkdir(skillRoot,{recursive:true})
  await writeFile(join(skillRoot,'SKILL.md'),'---\nname: folio-qa\ndescription: Local integration fixture\n---\n\nFOLIO_QA_SKILL_BODY\n')
  await writeFile(join(home,'config.toml'), 'openai_base_url = "' + base_url + '"\n'+(process.env.QA_AUTO?'model_auto_compact_token_limit = 16000\n':''))
  await writeFile(join(home,'auth.json'), JSON.stringify({OPENAI_API_KEY:key}))
  let address = await startServer()
  const call = (path,method='GET',body,status=200,extra={}) => new Promise((accept,reject)=>{
    const encoded=JSON.stringify(body)
    const req=request('http://'+address+'/api/'+path,{method,signal:AbortSignal.timeout(35000),
      headers:{'X-AgentsDock-Token':token,'Content-Type':'application/json',
        ...(encoded===undefined?{}:{'Content-Length':Buffer.byteLength(encoded)}),...extra}},res=>{
      let data=''
      res.setEncoding('utf8')
      res.on('data',s=>{data+=s})
      res.on('end',()=>{
        try {
          assert.ok(!data.includes(key),'provider secret returned')
          assert.equal(res.statusCode,status,method+' '+path+' '+data.slice(0,160))
          accept(status===403&&!data ? null : JSON.parse(data))
        } catch(e){reject(e)}
      })
    })
    req.on('error',reject)
    req.end(encoded)
  })
  const provider='admin/codex/provider'
  if(process.env.QA_NATIVE_CONTROLS){
    const restart='admin/restart', update='admin/update'
    const initial=await call(restart)
    assert.ok(initial.server_identity && initial.server_instance_id)
    const identity={expected_server_identity:initial.server_identity,expected_server_instance_id:initial.server_instance_id}
    assert.equal((await call(update)).phase,'idle')
    for(const action of ['start','check','ensure','cancel']){
      await call(update+'/'+action,'POST',{...identity,expected_server_instance_id:'stale'},409)
    }
    await call(update+'/ensure','POST',{...identity,manifest_base64:'e30=',signature_base64:'AAAA'},422)
    await call(update+'/cancel','POST',{...identity,schedule_id:'0'.repeat(32)},409)
    for(const backend of ['codex','cursor'])await call('admin/'+backend+'/auth/import','POST',{},400)
    await call('admin/claude/auth/login/complete','POST',{},400)
    await call('admin/claude/auth/login','DELETE')
    console.log('PASS stale update, invalid signature, cancellation and invalid credential rejection')
    for(const backend of ['claude','gemini']){
      const session=(await call('sessions','POST',{backend,cwd,title:'QA '+backend})).session
      assert.equal(session.backend,backend)
      const path='sessions/'+session.id+'/'+backend
      assert.deepEqual((await call(path+'/runtime')).pending_interactions,[])
      await call(path+'/interactions/missing/resolve','POST',{response:{decision:'accept'}},409)
      if(backend==='claude') await call(path+'/goal','PUT',{condition:''},400)
    }
    console.log('PASS Claude and Gemini session creation, runtime and stale approval rejection')
    const req={...identity,request_id:randomUUID(),confirmed:true}
    await call(restart,'POST',{...req,confirmed:false},422)
    await call(restart,'POST',req,202)
    let next
    for(let i=0;i<80;i++){
      await new Promise(resolve=>setTimeout(resolve,150))
      try{next=await call(restart)}catch{continue}
      if(next.server_instance_id!==initial.server_instance_id)break
    }
    assert.equal(next?.phase,'complete')
    assert.notEqual(next.server_instance_id,initial.server_instance_id)
    assert.equal(next.server_identity,initial.server_identity)
    assert.equal((await call('sessions')).sessions.length,2)
    await call(restart,'POST',{...req,request_id:randomUUID()},409)
    console.log('PASS confirmed idle restart, address reuse, new instance, session retention and stale rejection')
    return
  }
  if(checkDiscovery){
    const client=checkDiscovery('http://'+address,token)
    const candidates=await discoveryFixture(root,home,cwd,call,client.listLocalSessions.bind(client))
    if(process.env.QA_HISTORY_ONLY){
      const route='sessions/bulk-import'
      const picked=candidates.map(({backend,provider_session_id,cwd,label})=>({backend,provider_session_id,cwd,title:label}))
      await call(route,'POST',{items:[]},400)
      await call(route,'POST',{items:Array(26).fill(picked[0])},422)
      const bad={...picked[0],cwd:root}
      const {results}=await call(route,'POST',{items:[bad,bad,{backend:'codex',provider_session_id:'parked'}]})
      assert.deepEqual(results.map(r=>r.code),['candidate_changed','duplicate_request','already_imported'])
      const imported=await client.bulkImportSessions([...picked,{backend:'codex',provider_session_id:'missing'}])
      assert.equal(imported.pop().code,'not_found')
      assert.ok(imported.every(r=>r.ok),JSON.stringify(imported))
      async function checkReplay(api){
        assert.equal((await api.sessions()).length,4)
        assert.deepEqual(await api.listLocalSessions(500,true,true),[])
        for(const r of imported){
          const page=await api.sessionPage(r.session_id,{visible:false})
          const compact=await api.sessionPage(r.session_id,{compact:true,pageMode:'semantic'})
          assert.ok(compact.events.some(e=>e.type==='turn_started'))
          assert.equal(page.session.backend,r.backend)
          assert.equal(page.session.session_id,r.provider_session_id)
          assert.equal(page.events.at(-1).type,'turn_finished')
          assert.ok(page.events.slice(1).every(event=>event.imported))
          assert.equal(page.events.length,r.imported+3)
          assert.ok(!JSON.stringify(page.events).includes('encrypted_content'))
          const prompts=page.events.filter(e=>e.type==='turn_started').map(e=>e.prompt)
          assert.deepEqual(prompts,[{codex:'My question',claude:'user message',cursor:'Cursor question',gemini:'Gemini question'}[r.backend]])
          if(r.backend==='codex')assert.deepEqual(page.events.slice(3,5).map(e=>[e.type,e.text]),[['reasoning_summary','Working'],['assistant_text','Completed']])
        }
      }
      await checkReplay(client)
      await stopServer()
      address=await startServer()
      const fresh=checkDiscovery('http://'+address,token)
      await checkReplay(fresh)
      assert.ok((await fresh.bulkImportSessions(picked)).every(r=>r.code==='already_imported'))
      console.log('PASS native bulk import, per-item errors, replay, restart and duplicate protection')
      const byBackend=Object.fromEntries(imported.map(r=>[r.backend,r.session_id]))
      const sync=(b,options={force:true},status=200)=>call('sessions/'+byBackend[b]+'/import-history','POST',options,status)
      await sync('codex',{force:42},422)
      for(const b of ['gemini','cursor'])assert.equal((await sync(b)).imported,0)
      const rollout=join(root,'qa-rollouts','2026','visible.jsonl')
      const extend=(path,rows)=>writeFile(path,rows.map(v=>JSON.stringify(v)).join('\n')+'\n',{flag:'a'})
      const exchange=['My question','Working','Completed'].map((message,i)=>({type:'event_msg',payload:{
        type:i?'agent_message':'user_message',message,phase:[undefined,'commentary','final_answer'][i]}}))
      await extend(rollout,exchange)
      const previous=await fresh.importHistory(byBackend.codex)
      assert.equal(previous.events.filter(e=>e.type==='turn_started').length,1)
      assert.equal((await sync('codex',{force:true,limit:1})).imported,1)
      await stopServer()
      address=await startServer()
      const resumed=checkDiscovery('http://'+address,token)
      const id=byBackend.codex
      const indexPath=join(root,'state','sessions.json')
      const journalPath=join(root,'state','sessions',id,'events.jsonl')
      const intentPath=join(root,'state','admin','session-event-transaction.json')
      const before=JSON.parse(await readFile(indexPath,'utf8'))[id]
      const priorLog=await readFile(journalPath,'utf8')
      const appended=await resumed.importHistory(byBackend.codex,true)
      assert.deepEqual(appended.events.filter(e=>e.type==='turn_started').map(e=>e.prompt),['My question','My question'])
      assert.deepEqual(appended.events.filter(e=>e.type==='assistant_text').map(e=>e.text),['Completed','Completed'])
      assert.equal((await sync('codex')).imported,0)
      const transcript=join(home,'projects','p','visible.jsonl')
      await extend(transcript,[{type:'assistant',message:{content:[{type:'thinking',thinking:'hidden'},{type:'text',text:'answer'}]}}])
      const claude=await resumed.importHistory(byBackend.claude,true)
      assert.deepEqual(claude.events.filter(e=>e.type==='assistant_text').map(e=>e.text),['answer'])
      assert.ok(!JSON.stringify(claude.events).includes('hidden'))
      assert.equal((await sync('claude')).imported,0)
      await writeFile(transcript,JSON.stringify({type:'user',cwd,message:{content:'unrelated replacement'}})+'\n')
      assert.equal((await sync('claude')).imported,0)
      await stopServer()
      address=await startServer()
      const restored=checkDiscovery('http://'+address,token)
      assert.equal((await restored.sessionPage(byBackend.claude)).events.length,claude.events.length)
      assert.equal((await restored.sessionPage(byBackend.codex)).events.length,appended.events.length)
      console.log('PASS incremental import with repeated text, bounded reads, restart, source replacement and one-shot providers')
      await stopServer()
      // Materialize the two durable states on either side of the registry
      // commit, using real records from the preceding import.
      const index=JSON.parse(await readFile(indexPath,'utf8'))
      const after=index[id]
      const next=await readFile(journalPath,'utf8')
      assert.ok(next.startsWith(priorLog)&&next.length>priorLog.length)
      const intent=JSON.stringify({version:2,id,before,after,previous:priorLog,next})
      for(const committed of [false,true]){
        index[id]=committed?after:before
        await writeFile(indexPath,JSON.stringify(index))
        await writeFile(journalPath,committed?priorLog:next)
        await writeFile(intentPath,intent,{flag:'wx',mode:0o600})
        address=await startServer()
        const api=checkDiscovery('http://'+address,token)
        const recovered=await api.sessionPage(id)
        assert.equal(recovered.events.length,(committed?after:before).latest_event_seq)
        assert.equal(await readFile(journalPath,'utf8'),committed?next:priorLog)
        await assert.rejects(stat(intentPath),{code:'ENOENT'})
        await stopServer()
      }
      console.log('PASS startup rollback and roll-forward of interrupted native history transactions')
      address=await startServer()
      const automatic=checkDiscovery('http://'+address,token)
      const question=message=>({type:'event_msg',payload:{type:'user_message',message}})
      const waitForPrompt=async message=>{
        for(let i=0;i<100;i++){
          const page=await automatic.sessionPage(id)
          if(page.events.some(e=>e.prompt===message)){
            assert.equal(page.events.filter(e=>e.prompt===message).length,1)
            return page
          }
          await sleep(100)
        }
        assert.fail('background refresh did not import '+message)
      }
      await extend(rollout,[question('external on open')])
      await Promise.all(Array.from({length:4},()=>automatic.sessionPage(id)))
      const opened=await waitForPrompt('external on open')
      const retryPath='sessions/'+id+'/history/maintenance'
      await call('sessions/no-such-session/history/maintenance','POST',{},404)
      await extend(rollout,[question('explicit retry')])
      const retry=await call(retryPath,'POST',{},202)
      assert.equal(retry.scheduled,true)
      const retried=await waitForPrompt('explicit retry')
      assert.equal(retried.events.length,opened.events.length+3)
      await stopServer()
      address=await startServer()
      const finalClient=checkDiscovery('http://'+address,token)
      assert.equal((await finalClient.sessionPage(id)).events.length,retried.events.length)
      await sleep(600)
      assert.equal((await finalClient.sessionPage(id)).events.length,retried.events.length)
      console.log('PASS history refresh on open, concurrent readers, explicit retry, cold reopen and no duplicates')
      await stopServer()
      await extend(rollout,Array.from({length:7},(_,i)=>question('stream '+i)))
      address=await startServer()
      const streamClient=checkDiscovery('http://'+address,token)
      const received=[]
      const disconnect=streamClient.stream(id,retried.events.at(-1).seq,e=>received.push(e),()=>{})
      try{
        for(let i=0;i<150&&received.filter(e=>e.type==='turn_finished').length<3;i++)await sleep(100)
        assert.deepEqual(received.filter(e=>e.type==='turn_started').map(e=>e.prompt),Array.from({length:7},(_,i)=>'stream '+i))
        assert.equal(received.filter(e=>e.type==='turn_finished').length,3)
        assert.ok(received.every((e,i)=>e.seq===retried.events.at(-1).seq+1+i))
      }finally{disconnect()}
      console.log('PASS WebSocket-only refresh with three batches and contiguous sequence numbers')
      const prunePath='sessions/'+id+'/history/prune-duplicates'
      const previewPage=await streamClient.sessionPage(id)
      const rawBefore=await readFile(journalPath,'utf8')
      const priorPrune=JSON.parse(await readFile(indexPath,'utf8'))[id]
      await call(prunePath,'POST',{dry_run:'false'},422)
      await call(prunePath,'POST',{dryrun:false},422)
      const preview=await call(prunePath,'POST',{})
      assert.equal(preview.dry_run,true)
      assert.equal(preview.removed_events,6)
      assert.equal(preview.removed_runs,2)
      assert.equal(preview.bytes_before,Buffer.byteLength(rawBefore))
      assert.equal(await readFile(journalPath,'utf8'),rawBefore)
      const cleaned=await call(prunePath,'POST',{dry_run:false})
      assert.deepEqual(cleaned,{...preview,dry_run:false})
      const page=await streamClient.sessionPage(id)
      assert.equal(page.events.at(-1).pruned,true)
      assert.equal(page.events.at(-1).seq,previewPage.events.at(-1).seq+1)
      assert.equal(page.events.length,previewPage.events.length-preview.removed_events+1)
      assert.equal(page.events.filter(e=>e.prompt==='My question').length,1)
      assert.equal(page.events.filter(e=>e.text==='Completed').length,1)
      assert.equal(page.events.filter(e=>e.text==='Working').length,2)
      assert.ok(!page.events.some(e=>e.type==='_event_sequence_checkpoint'))
      assert.ok(page.events.slice(0,-1).every(e=>previewPage.events.some(p=>p.seq===e.seq&&p.id===e.id)))
      assert.equal((await call(prunePath,'POST',{dry_run:false})).removed_events,0)
      await stopServer()
      const pruneIndex=JSON.parse(await readFile(indexPath,'utf8'))
      const afterPrune=pruneIndex[id]
      const rawPruned=await readFile(journalPath,'utf8')
      const pruneIntent=JSON.stringify({version:3,id,before:priorPrune,after:afterPrune,previous:rawBefore,next:rawPruned})
      for(const committed of [false,true]){
        pruneIndex[id]=committed?afterPrune:priorPrune
        await writeFile(indexPath,JSON.stringify(pruneIndex))
        await writeFile(journalPath,committed?rawBefore:rawPruned)
        await writeFile(intentPath,pruneIntent,{flag:'wx',mode:0o600})
        address=await startServer()
        const recovery=checkDiscovery('http://'+address,token)
        assert.deepEqual((await recovery.sessionPage(id)).events,committed?page.events:previewPage.events)
        await assert.rejects(stat(intentPath),{code:'ENOENT'})
        await stopServer()
      }
      console.log('PASS prune rollback and roll-forward after interrupted journal replacement')
      address=await startServer()
      const reopened=checkDiscovery('http://'+address,token)
      assert.deepEqual((await reopened.sessionPage(id)).events,page.events)
      await extend(rollout,[question('after prune')])
      const continued=await reopened.importHistory(id,true)
      assert.equal(continued.events.at(-2).prompt,'after prune')
      assert.equal(continued.events.at(-2).seq,page.events.at(-1).seq+2)
      assert.equal(continued.events.filter(e=>e.text==='Completed').length,1)
      console.log('PASS prune preview, apply, retained commentary, idempotence, restart and stable sequence numbers')
      return
    }
  }
  if(checkProviders)await checkProviders('http://'+address,token,new URL(base_url).origin,key)
  const credentials={base_url,api_key:key}
  assert.equal((await call(provider)).configured,false)
  for (const action of ['/models','/test']) {
    const result=await call(provider+action,'POST',credentials)
    assert.ok(JSON.stringify(result).includes('gpt-5.5'))
  }
  const custom='admin/provider-models/codex'
  const unverified=await call(provider,'PUT',{...credentials,model:'gpt-5.5'})
  await call(custom,'PUT',{expected_revision:unverified.credential_id,model:'gpt-5.5'},409)
  const verified=await call(provider,'PUT',{...credentials,model:'gpt-5.5',verify_connection:true})
  assert.equal((await call(custom)).revision,verified.credential_id)
  const switched=await call(custom,'PUT',{expected_revision:verified.credential_id,model:'gpt-5.5'})
  assert.notEqual(switched.revision,verified.credential_id)
  await call(custom,'PUT',{expected_revision:verified.credential_id,model:'stale'},409)
  const saved=await call(provider)
  assert.equal(saved.connection_verified,true)
  assert.equal(saved.configured,true)
  assert.equal(saved.base_url,base_url)
  assert.ok(JSON.stringify(await call(provider+'/models')).includes('gpt-5.5'))
  const login=await call('admin/codex/auth')
  assert.equal(login.auth_mode,'apiKey')
  assert.equal((await call('runtime/usage?backend=codex')).account_kind,'api_key')
  const picker=(await call('runtime/catalog')).backends.codex
  assert.equal(picker.custom_provider.credential_id,saved.credential_id)
  assert.equal(picker.native_credentials_present,true)
  console.log('Provider checks passed')
  const limits='admin/codex/subagents'
  const cap='max_concurrent_threads_per_session'
  assert.equal((await call(limits))[cap],null)
  for(const invalid of [true,0,-1,1.5,9007199254740992,'3'])await call(limits,'PUT',{[cap]:invalid},422)
  assert.equal((await call(limits,'PUT',{[cap]:2}))[cap],2)
  const session = await call('sessions','POST',{backend:'codex',cwd,model:'gpt-5.5',codex_provider:'custom',
    codex_approval_policy:'never',codex_sandbox_mode:'read-only',provider_jobs_access:'blocked'})
  const path='sessions/'+session.session.id
  assert.deepEqual(await call(path+'/codex/goal'),{enabled:true,goal:null,time_budget_seconds:null,time_budget_exhausted:false})
  const profiles=(await call(path+'/codex/permission-profiles')).profiles
  assert.ok(Array.isArray(profiles)&&profiles.every(p=>typeof p.allowed==='boolean'&&p.id))
  console.log('PASS goal read and permission profiles',profiles.length)
  const runtime=path+'/codex/runtime'
  const load=path+'/codex/load'
  const empty=await call(load,'POST',{})
  await call(path+'/codex/compact','POST',{},409)
  assert.equal(empty.persisted_thread,false)
  assert.equal(empty.thread_loaded,false)
  assert.deepEqual(empty.permission_profiles,profiles)
  assert.equal((await call(runtime)).status.type,'notLoaded')
  const send = name => call(path+'/turns','POST',{prompt:name,client_request_id:'test_request_'+name})
  const until = async predicate => {
    for(let i=0;i<180;i++){if(await predicate())return;await sleep(200)}
    throw Error('Timed out waiting for '+predicate+' requests='+held)
  }
  if(process.env.QA_MAIL_REPLY){
    held=2
    const other=await call('sessions','POST',{backend:'codex',cwd,model:'gpt-5.5',codex_provider:'custom',
      codex_approval_policy:'never',codex_sandbox_mode:'workspace-write',provider_jobs_access:'blocked'})
    const to='sessions/'+other.session.id
    await call(to+'/turns','POST',{prompt:'seed context',client_request_id:'seed_request'})
    await until(async()=> (await call(to)).events.some(e=>e.type==='turn_finished'))
    await stopServer()
    const file=join(root,'state','sessions.json')
    const rows=JSON.parse(await readFile(file,'utf8'))
    const grant=(peer,a,b)=>[{target_session_id:peer,pair_id:'pair_'+'a'.repeat(32),
      route_id:'route_'+a.repeat(32),paired_route_id:'route_'+b.repeat(32),alias:'peer',
      revision:'rev_'+'b'.repeat(32),actions:['instruction','request_reply']}]
    rows[session.session.id].provider_cross_chat_routes=grant(other.session.id,'1','2')
    rows[other.session.id].provider_cross_chat_routes=grant(session.session.id,'2','1')
    await writeFile(file,JSON.stringify(rows))
    const recover=process.env.QA_MAIL_REPLY==='recover'
    address=await startServer(!recover)
    const ask={helper:'chats',arguments:['send','--route','route_'+'1'.repeat(32),
      '--idempotency-key','reply_request','--request-reply','--message-stdin'],stdin:'QUESTION_FIXTURE'}
    scopedTools=[sendArgs,ask]
    mcpStep=1
    await call(path+'/turns','POST',{prompt:'send question',client_request_id:'ask_request'})
    if(recover){
      await until(async()=> (await call(path)).events.some(e=>e.type==='turn_finished'))
      await stopServer()
      const db=new DatabaseSync(join(root,'state','cross_chat.sqlite3'))
      db.prepare("INSERT INTO chat_mailbox_wakes(target_session_id,last_attempt_seq,through_seq,state,run_id,updated_at) VALUES(?,2,2,'admitted',?,?)")
        .run(other.session.id,randomUUID(),new Date().toISOString())
      db.close()
      address=await startServer()
    }
    await until(async()=> (await call(path)).events.some(e=>e.type==='turn_finished'))
    await until(async()=> (await call(path)).events.some(e=>e.type==='chat_conversation_message_received'))
    const incoming=(await call(path+'/inbox')).messages
    assert.equal((await call(to)).events.filter(e=>e.type==='turn_started').length,1)
    assert.equal(incoming.length,1)
    assert.equal(incoming[0].body,'RESPONSE_FIXTURE')
    const received=(await call(to+'/inbox')).messages
    assert.equal(received.length,2)
    const question=received.find(m=>m.body==='QUESTION_FIXTURE')
    assert.ok(question.read_at)
    assert.equal(incoming[0].reply_to_message_id,question.message_id)
    assert.ok(!received.find(m=>m.body===sendArgs.stdin).read_at)
    await sleep(800)
    assert.equal((await call(path)).events.filter(e=>e.type==='turn_started').length,1)
    console.log('PASS scoped automatic reply, receipt, ordinary mail left unread and no reply loop')
    return
  }
  assert.equal((await call('health')).capabilities.windows_terminal.available,process.platform==='win32')
  const term=path+'/terminal'
  assert.equal((await call(term)).exists,false)
  const consoleInfo=await call(term+'/open','POST',{cwd})
  assert.ok(consoleInfo.created&&consoleInfo.pane_pid)
  try{
    assert.equal((await call(term+'/open','POST',{cwd})).created,false)
    assert.equal((await call(term+'/resize','POST',{columns:93,rows:32})).columns,93)
    await call(term+'/input','POST',{key:'invalid'},400)
    await call(term+'/input','POST',{text:process.platform==='win32'?
      "if (!$env:AGENTSDOCK_AGENT_TOKEN) { Write-Output ('CLEAN_' + (123+456)) }":
      'test -z "$AGENTSDOCK_AGENT_TOKEN" && echo CLEAN_$((123+456))'})
    await until(async()=>(await call(term)).text.includes('CLEAN_579'))
    assert.equal((await call(term+'/action','POST',{action:'new-window'})).windows.length,2)
    assert.equal((await call(term+'/action','POST',{action:'previous-window'})).windows[0].active,true)
    await call(term+'/action','POST',{action:'kill-window',target:'1'})
    await call(term+'/action','POST',{action:'kill-window',target:'0'},409)
    assert.equal((await call(term+'/windows')).windows.length,1)
  }finally{assert.equal((await call(term,'DELETE')).killed,true)}
  assert.equal((await call(term,'DELETE')).killed,false)
  assert.throws(()=>process.kill(consoleInfo.pane_pid,0),{code:'ESRCH'})
  console.log('PASS PTY command, token isolation, resize, windows and close')
  await send('first')
  await until(()=>held===1)
  assert.equal((await call(limits,'PUT',{[cap]:4}))[cap],4)
  assert.equal((await call(runtime)).status.type,'active')
  await call(path+'/import-history','POST',{force:true},409)
  await call(path+'/history/maintenance','POST',{},409)
  await call(path+'/history/prune-duplicates','POST',{dry_run:false},409)
  await call(load,'POST',{},409)
  const diagnostics=await call('diagnostics/host?limit=1')
  assert.ok(diagnostics.latest.pressure.cpu_count>0)
  assert.ok(diagnostics.latest.active_runs.some(run=>run.session_id===session.session.id))
  await call(path,'DELETE',undefined,409)
  assert.equal(diagnostics.records.length,1)
  assert.ok(!JSON.stringify(diagnostics).includes(token))
  await call('diagnostics/host?limit=no','GET',undefined,422)
  console.log('PASS host sample, active run, bounded tail and token exclusion')
  const processInfo=await call(path+'/processes')
  assert.equal(processInfo.active,true)
  assert.equal(processInfo.transport,'app-server')
  assert.ok(processInfo.run_id)
  assert.equal(processInfo.pid,null)
  await call(path+'/codex/compact','POST',{},409)
  const logRoute=path+'/processes/log'
  await call(logRoute,'GET',undefined,422)
  await call(logRoute+'?path=example.log&lines=x','GET',undefined,422)
  await call('sessions/missing/processes/log?path=example.log','GET',undefined,404)
  if(checkDiscovery){
    const api=checkDiscovery('http://'+address,token)
    await assert.rejects(api.processLog(session.session.id,join(cwd,'example.log')),e=>e.status===403)
  }
  console.log('PASS invalid log query and unattached log isolation')
  const background=path+'/codex/background-terminals'
  await call(background+'/clean','POST',{confirmed:false},400)
  await call(background+'/terminate','POST',{process_id:'missing'},400)
  assert.deepEqual(await call(background),{supported:true,terminals:[]})
  console.log('PASS active background enumeration and explicit confirmation')
  const a=await send('second'), b=await send('third')
  assert.ok(a.queued_id && b.queued_id)
  assert.equal((await send('third')).queued_id,b.queued_id)
  const queue=path+'/queue/'
  await call(queue+a.queued_id,'PATCH',{prompt:'revised'})
  await call(queue+b.queued_id+'/move','POST',{direction:'up'})
  assert.deepEqual((await call(path)).queued_turns.map(t=>t.prompt),['third','revised'])
  await call(queue+a.queued_id,'DELETE')
  assert.deepEqual((await call(path)).queued_turns.map(t=>t.prompt),['third'])
  await call(queue+b.queued_id+'/run-now','POST',{})
  await until(()=>held===2)
  await call(path+'/stop','POST',{})
  await until(async()=>!(await call(path+'/processes')).active)
  const savedGoal=await call(path+'/codex/goal','PUT',{objective:'Paused during chat',status:'paused'})
  assert.equal(savedGoal.goal.status,'paused')
  await send('fourth')
  await until(async()=> (await call(path)).events.some(e=>e.type==='turn_finished' && e.result_text==='WINDOWS_NATIVE_OK'))
  await until(async()=> (await call(path)).session.subagent_limit_control?.effective_limit===4)
  const chatLimit=async value=>(await call(path,'PATCH',{subagent_limit:value})).session.subagent_limit_control
  assert.equal((await chatLimit(3)).effective_limit,3)
  assert.equal((await call(limits))[cap],4)
  assert.equal((await chatLimit(null)).effective_limit,4)
  console.log('PASS Codex idle limit application, session override and reset')
  assert.equal((await call(path+'/codex/goal')).goal.status,'paused')
  await call(path+'/codex/goal','DELETE')
  const journal=(await call(path)).events
  assert.deepEqual(journal.filter(e=>e.type.startsWith('codex_goal_')).map(e=>e.type),['codex_goal_updated','codex_goal_cleared'])
  assert.equal(journal.filter(e=>e.type==='turn_finished' && e.stopped).length,2)
  assert.equal((await call(path+'/processes')).active,false)
  await call(logRoute+'?path=example.log','GET',undefined,404)
  const trace=path+'/runs/'+processInfo.run_id+'/trace'
  const last=journal.find(e=>e.type==='turn_finished'&&e.run_id===processInfo.run_id)
  assert.equal((await call(trace+'?anchor_seq='+last.seq)).next_after,last.seq)
  await call(trace+'?anchor_seq='+(last.seq+1),'GET',undefined,404)
  await call(trace+'?limit=0','GET',undefined,422)
  console.log('PASS process lifecycle and trace bounds')
  const index=await call(path+'/timeline-index')
  assert.equal(index.session_id,session.session.id)
  assert.equal(index.latest_seq,journal.at(-1).seq)
  await stopServer()
  address = await startServer()
  assert.equal((await call(provider)).credential_id, saved.credential_id)
  assert.equal((await call(limits))[cap],4)
  const cold=await call(runtime)
  assert.equal(cold.thread_loaded,false)
  assert.ok(cold.provider_session_id)
  const resumed=await call(load,'POST',{})
  assert.equal(resumed.thread_loaded,true)
  assert.equal(resumed.status.type,'idle')
  assert.equal(resumed.provider_session_id,cold.provider_session_id)
  console.log('PASS passive runtime snapshot and explicit thread resume')
  assert.deepEqual((await call(path)).events, journal)
  await send('fourth')
  assert.equal((await call(path)).latest_seq, index.latest_seq)
  assert.equal(held, 3)
  const goalRoute=path+'/codex/goal'
  await call(goalRoute,'PUT',{},400)
  await call(goalRoute,'PUT',{time_budget_seconds:0},422)
  await call(goalRoute,'PUT',{time_budget_seconds:90},409)
  if(checkDiscovery){
    const api=checkDiscovery('http://'+address,token)
    const id=session.session.id
    const created=await api.setCodexGoal(id,{objective:' Test persisted goal ',status:'paused',time_budget_seconds:90,token_budget:1000})
    assert.equal(created.goal.objective,'Test persisted goal')
    assert.equal(created.goal.status,'paused')
    assert.equal(created.goal.tokenBudget,1000)
    assert.equal(created.time_budget_seconds,90)
    const updated=await api.setCodexGoal(id,{time_budget_seconds:100})
    assert.equal(updated.time_budget_seconds,100)
    assert.equal(updated.goal.objective,created.goal.objective)
    await stopServer()
    address=await startServer()
    const reopened=checkDiscovery('http://'+address,token)
    assert.deepEqual(await reopened.codexGoal(id),{enabled:true,...updated})
    const unlimited=await reopened.setCodexGoal(id,{time_budget_seconds:null,token_budget:null})
    assert.equal(unlimited.time_budget_seconds,null)
    assert.equal(unlimited.goal.tokenBudget,null)
    const cleared={goal:null,time_budget_seconds:null,time_budget_exhausted:false}
    assert.deepEqual(await reopened.clearCodexGoal(id),cleared)
    assert.deepEqual(await reopened.clearCodexGoal(id),cleared)
    assert.deepEqual(await reopened.codexGoal(id),{enabled:true,...cleared})
    const persisted=(await call(path)).events
    assert.deepEqual(persisted.slice(0,journal.length),journal)
    const changes=persisted.slice(journal.length)
    assert.deepEqual(changes.map(e=>e.type),['codex_goal_updated','codex_goal_updated','codex_goal_updated','codex_goal_cleared'])
    assert.deepEqual(changes.slice(0,3).map(e=>e.time_budget_seconds),[90,100,null])
    journal.push(...changes)
    assert.equal(held,3)
    console.log('PASS Electron paused goal, budgets, restart, clear and no dispatch')
    if(process.env.QA_ROTATE_ONLY){
      const rotate=path+'/codex/rotate'
      await call(rotate,'POST',{reason:'x'.repeat(501)},422)
      await call(rotate,'POST',{summary:'false'},422)
      const updates=[],live=[]
      let connected=false
      const disconnect=reopened.stream(id,persisted.at(-1).seq,e=>live.push(e),ok=>{connected=ok},e=>updates.push(e))
      await until(()=>connected)
      const result=await call(rotate,'POST',{reason:'  QA handoff  '})
      await until(()=>updates.some(e=>e.context_usage_state==='cleared')&&live.some(e=>e.type==='codex_thread_rotated'))
      disconnect()
      assert.equal(updates.at(-1).usage_generation,result.usage_generation)
      assert.ok(cold.thread_hygiene.rollout_bytes>0)
      assert.ok(result.rotated_threads.at(-1).rollout_bytes>0)
      assert.equal(result.thread_hygiene.rollout_bytes,null)
      assert.equal(result.rotated_thread_id,cold.provider_session_id)
      assert.ok(result.rotated&&!result.thread_loaded&&!result.persisted_thread)
      assert.equal(result.context_usage_state,'cleared')
      assert.equal(result.rotated_threads.at(-1).reason,'QA handoff')
      assert.equal((await call(rotate,'POST',{})).rotated,false)
      const rotated=(await call(path)).events
      assert.deepEqual(rotated.slice(0,-1),journal)
      assert.equal(rotated.at(-1).type,'codex_thread_rotated')
      assert.equal(rotated.at(-1).summary_included,true)
      assert.equal(held,3)
      await stopServer()
      // Materialize the two durable interruption points. The detached chat
      // must replay the missing record exactly once, even across a restart.
      const registryPath=join(root,'state','sessions.json')
      const journalPath=join(root,'state','sessions',id,'events.jsonl')
      const original=await readFile(journalPath,'utf8')
      const lines=original.trimEnd().split('\n')
      const {session_id,seq,...event}=JSON.parse(lines.pop())
      assert.equal(session_id,id)
      assert.equal(event.type,'codex_thread_rotated')
      for(const beforeAppend of [true,false]){
        const registry=JSON.parse(await readFile(registryPath,'utf8'))
        const row=registry[id]
        assert.equal(row.memory_seed_used,false)
        assert.ok(row.memory_seed.includes('QA handoff'))
        row._codex_rotation_pending={after:seq-1,event}
        await writeFile(registryPath,JSON.stringify(registry))
        if(beforeAppend)await writeFile(journalPath,lines.join('\n')+'\n')
        address=await startServer()
        assert.equal((await call(rotate,'POST',{})).rotated,false)
        assert.deepEqual((await call(path)).events,rotated)
        await stopServer()
        assert.ok(!JSON.parse(await readFile(registryPath,'utf8'))[id]._codex_rotation_pending)
      }
      console.log('PASS rotation recovery before and after journal publication')
      address=await startServer()
      assert.deepEqual((await call(path)).events,rotated)
      assert.equal((await call(runtime)).persisted_thread,false)
      const dispatch=async name=>{
        const before=held
        await send(name)
        await until(async()=>!(await call(path+'/processes')).active)
        const latest=(await call(path)).events.at(-1)
        assert.equal(latest.result_text,'WINDOWS_NATIVE_OK',JSON.stringify(latest))
        assert.equal(held,before+1)
        return (await call(runtime)).provider_session_id
      }
      const next=await dispatch('seeded')
      assert.ok(next&&next!==cold.provider_session_id)
      assert.equal(seeds.length,1)
      assert.ok(seeds[0].includes('QA handoff')&&seeds[0].includes('WINDOWS_NATIVE_OK'))
      await stopServer()
      assert.equal(JSON.parse(await readFile(registryPath,'utf8'))[id].memory_seed_used,true)
      address=await startServer()
      assert.equal(await dispatch('continued'),next)
      assert.equal(seeds.length,1)
      assert.deepEqual((await call(path)).events.slice(0,rotated.length),rotated)
      await call(rotate,'POST',{summary:false})
      assert.equal((await call(path)).events.at(-1).summary_included,false)
      const clean=await dispatch('clean')
      assert.ok(clean&&clean!==next)
      assert.equal(seeds.length,0)
      holdSide=true
      await send('busy')
      await until(()=>held===7)
      await call(rotate,'POST',{},409)
      await call(path+'/stop','POST',{})
      await until(async()=>!(await call(path+'/processes')).active)
      assert.equal((await call(runtime)).provider_session_id,clean)
      console.log('PASS Codex rotation, history, one handoff, restart, unseeded turn and busy rejection')
      return
    }
    if(process.env.QA_SHELL_ONLY){
      const route=path+'/codex/shell'
      const command='echo FOLIO_NATIVE_SHELL'
      await call(route,'POST',{command,confirmed:false},400)
      await call(route,'POST',{command,confirmed:'true'},400)
      await call(route,'POST',{command,confirmed:true},403,{Origin:'https://example.invalid'})
      await call(route,'POST',{command:' ',confirmed:true},422)
      const accepted=await reopened.shellCodexThread(id,{command,confirmed:true})
      assert.ok(accepted.accepted&&accepted.operation_id)
      await until(async()=>!(await reopened.processes(id)).active)
      const page=(await call(path)).events
      assert.deepEqual(page.slice(0,persisted.length),persisted)
      const shell=page.slice(persisted.length)
      console.log('Native shell events',shell.map(e=>[e.type,e.exit_code,e.status]))
      assert.deepEqual(shell.map(e=>e.type),['codex_shell_started','tool_started','tool_finished','codex_shell_finished'])
      assert.ok(shell.every(e=>e.run_id===accepted.operation_id))
      assert.equal(shell[0].unsandboxed,true)
      assert.ok(shell[2].output.includes('FOLIO_NATIVE_SHELL'))
      assert.equal(shell[3].exit_code,0)
      assert.equal(held,3)
      await stopServer()
      address=await startServer()
      assert.deepEqual((await call(path)).events,page)
      await send('after-shell')
      await until(async()=>(await call(path)).events.slice(page.length).some(e=>e.type==='turn_finished'&&e.result_text==='WINDOWS_NATIVE_OK'))
      console.log('PASS Electron confirmed shell, native output, restart and subsequent chat')
      await until(async()=>!(await call(path+'/processes')).active)
      const api=checkDiscovery('http://'+address,token)
      const count=held
      holdSide=true
      await send('during-shell')
      await until(()=>held>count)
      const owner=(await api.processes(id)).run_id
      const nested=await api.shellCodexThread(id,{command:'echo ACTIVE_FOLIO_TEST',confirmed:true})
      assert.ok(nested.accepted)
      await until(async()=>(await call(path)).events.some(e=>e.type==='tool_finished'&&String(e.output).includes('ACTIVE_FOLIO_TEST')))
      assert.equal((await api.processes(id)).run_id,owner)
      await call(route,'POST',{command:'echo REJECT_DUPLICATE_PENDING',confirmed:true},409)
      await call(path+'/stop','POST',{})
      await until(async()=>!(await api.processes(id)).active)
      const events=(await call(path)).events.filter(e=>e.run_id===owner)
      assert.equal(events.filter(e=>e.type==='tool_finished').length,1)
      assert.deepEqual(events.filter(e=>e.operation_id===nested.operation_id).map(e=>e.type),['codex_shell_started','codex_shell_finished'])
      assert.equal(events.at(-1).type,'turn_finished')
      console.log('PASS active Codex shell shares the original turn and emits output once')
      return
    }
    if(process.env.QA_REVIEW_ONLY){
      const route=path+'/codex/review'
      const target={type:'custom',instructions:'Review the current changes.'}
      await call(route,'POST',{target,delivery:'detached'},501)
      await call(route,'POST',{target:{type:'baseBranch'}},400)
      const accepted=await reopened.reviewCodexThread(id,{target})
      assert.ok(accepted.accepted&&accepted.operation_id&&accepted.turn_id)
      await until(async()=>!(await reopened.processes(id)).active)
      const page=(await call(path)).events
      assert.deepEqual(page.slice(0,persisted.length),persisted)
      const review=page.slice(persisted.length)
      console.log('Review lifecycle',review.map(e=>[e.type,e.status,e.text?.length]))
      assert.equal(review[0].type,'codex_review_started')
      assert.deepEqual(review[0].target,target)
      assert.equal(review.at(-1).type,'codex_review_finished')
      assert.equal(review.at(-1).status,'completed')
      assert.equal(review.filter(e=>e.type==='assistant_text'&&e.text.includes('QA_REVIEW_OK')).length,1)
      assert.ok(review.every(e=>e.run_id===accepted.operation_id))
      holdSide=true
      const next=await reopened.reviewCodexThread(id,{target})
      await until(()=>held>=5)
      await call(route,'POST',{target},409)
      await call(path+'/stop','POST',{})
      await until(async()=>!(await reopened.processes(id)).active)
      const records=(await call(path)).events
      assert.equal(records.at(-1).status,'interrupted')
      assert.equal(records.at(-1).operation_id,next.operation_id)
      await stopServer()
      address=await startServer()
      assert.deepEqual((await call(path)).events,records)
      holdSide=false
      await send('after-review')
      await until(async()=>(await call(path)).events.slice(records.length).some(e=>e.type==='turn_finished'&&e.result_text==='WINDOWS_NATIVE_OK'))
      console.log('PASS Electron inline review, output, stop, restart and subsequent chat')
      return
    }
    if(process.env.QA_COMPACT_ONLY){
      const before=(await call(runtime)).token_usage_snapshot
      assert.equal(before?.total_tokens,17000)
      const accepted=await reopened.compactCodexThread(id)
      assert.equal(accepted.accepted,true)
      assert.ok(accepted.operation_id)
      await until(async()=>!(await reopened.processes(id)).active)
      const updated=(await call(path)).events
      assert.deepEqual(updated.slice(0,persisted.length),persisted)
      const compact=updated.slice(persisted.length)
      assert.deepEqual(compact.map(e=>e.type),['codex_compaction_started','codex_compaction_completed'])
      assert.ok(compact.every(e=>e.operation_id===accepted.operation_id))
      assert.equal(compact[1].status,'completed')
      assert.equal((await call(runtime)).thread_hygiene.compaction_count,1)
      assert.deepEqual(compact[1].token_usage_before,before)
      assert.ok(compact[1].turn_id)
      await stopServer()
      address=await startServer()
      assert.deepEqual((await call(path)).events,updated)
      const packets=[],timeline=[]
      let connected=false
      const disconnect=checkDiscovery('http://'+address,token).stream(id,updated.at(-1).seq,e=>timeline.push(e),ok=>{connected=ok},e=>packets.push(e))
      await until(()=>connected)
      await send('after-compact')
      await until(async()=>(await call(path)).events.slice(updated.length).some(e=>e.type==='turn_finished'&&e.result_text==='WINDOWS_NATIVE_OK'))
      await until(async()=>!(await call(path+'/processes')).active)
      await until(()=>packets.length&&timeline.some(e=>e.type==='turn_finished'))
      if(process.env.QA_AUTO){
        console.log('Triggering next turn after usage',packets.at(-1).context_usage_snapshot.total_tokens,held)
        await send('trigger-automatic')
        await until(()=>timeline.filter(e=>e.type==='turn_finished').length===2)
        await until(async()=>!(await call(path+'/processes')).active)
      }
      disconnect()
      const sample=packets.at(-1)
      assert.equal(sample.runtime,'context_usage')
      assert.equal(sample.ephemeral,true)
      assert.ok(!('seq' in sample))
      const state=await call(runtime)
      assert.equal(sample.usage_generation,state.usage_generation)
      assert.deepEqual(sample.context_usage_snapshot,state.context_usage_snapshot)
      assert.deepEqual(timeline.map(e=>e.seq),timeline.map((_,i)=>updated.at(-1).seq+i+1))
      const automatic=timeline.filter(e=>e.compaction_id)
      console.log('PASS live usage and contiguous events, automatic edges',automatic.length)
      if(process.env.QA_AUTO){
        assert.deepEqual(automatic.map(e=>e.type),['codex_compaction_started','codex_compaction_completed'])
        assert.equal(automatic[0].compaction_id,automatic[1].compaction_id)
      }
      holdSide=true
      const previous=held
      const interrupted=await checkDiscovery('http://'+address,token).compactCodexThread(id)
      await until(()=>held>previous)
      await call(path+'/codex/compact','POST',{},409)
      await call(path+'/stop','POST',{})
      await until(async()=>!(await call(path+'/processes')).active)
      const pair=(await call(path)).events.filter(e=>e.operation_id===interrupted.operation_id)
      assert.equal(pair.length,2)
      assert.equal(pair[1].status,'interrupted')
      const durable=(await call(path)).events
      assert.ok(!durable.some(e=>e.type==='provider_runtime_changed'))
      assert.deepEqual(durable.filter(e=>e.compaction_id),automatic)
      const savedUsage=(await call(runtime)).context_usage_snapshot
      await stopServer()
      address=await startServer()
      assert.deepEqual((await call(runtime)).context_usage_snapshot,savedUsage)
      assert.equal((await call(runtime)).thread_hygiene.compaction_count,process.env.QA_AUTO?2:1)
      assert.deepEqual((await call(path)).events,durable)
      console.log('PASS Electron compaction, usage, paired events, restart, subsequent send and interruption')
      return
    }
    if(process.env.QA_GOALS_ONLY){
      const active=await reopened.setCodexGoal(id,{objective:'Check the goal in isolation',status:'active',time_budget_seconds:3})
      assert.equal(active.goal.status,'active')
      console.log('Goal activation accepted')
      await until(()=>held>4)
      await until(async()=>!(await reopened.processes(id)).active)
      const paused=await reopened.codexGoal(id)
      assert.equal(paused.goal.status,'paused')
      assert.equal(paused.time_budget_exhausted,true)
      await call(goalRoute,'PUT',{status:'active'},409)
      const before=held
      const again=await reopened.setCodexGoal(id,{status:'active',time_budget_seconds:60})
      assert.equal(again.goal.status,'active')
      await until(()=>held>before)
      await call(path+'/stop','POST',{})
      await until(async()=>!(await reopened.processes(id)).active)
      assert.equal((await reopened.codexGoal(id)).goal.status,'paused')
      const events=(await call(path)).events.slice(persisted.length)
      const starts=events.filter(e=>e.type==='turn_started')
      assert.equal(starts.length,2)
      assert.ok(events.some(e=>e.type==='assistant_text'&&e.run_id===starts[0].run_id&&e.text==='WINDOWS_NATIVE_OK'))
      for(const start of starts)assert.equal(events.filter(e=>e.run_id===start.run_id&&e.type==='turn_finished'&&e.stopped).length,1)
      await stopServer()
      address=await startServer()
      const afterRestart=checkDiscovery('http://'+address,token)
      assert.equal((await afterRestart.codexGoal(id)).goal.status,'paused')
      assert.deepEqual((await call(path)).events.slice(persisted.length),events)
      await afterRestart.clearCodexGoal(id)
      for(const action of ['pause','clear']){
        const seen=held
        await afterRestart.setCodexGoal(id,{objective:'Interrupt active goal '+action,status:'active',time_budget_seconds:60})
        await until(()=>held>seen)
        if(action==='pause')await afterRestart.setCodexGoal(id,{status:'paused'})
        else await afterRestart.clearCodexGoal(id)
        await until(async()=>!(await afterRestart.processes(id)).active)
        const final=await afterRestart.codexGoal(id)
        if(action==='pause')assert.equal(final.goal.status,'paused')
        else assert.deepEqual(final,{enabled:true,...cleared})
      }
      console.log('PASS Electron goal activation, deadline, blocked resume, budget increase and stop')
      return
    }
  }
  const side=path+'/side-chat'
  const first=await call(side)
  assert.deepEqual(first.exchanges,[])
  const submit=(input,status=202)=>call(side,'POST',input,status)
  const question={side_chat_id:first.side_chat_id,request_id:'side1',question:'isolated follow-up',model:'gpt-5.5',effort:'medium'}
  await submit({...question,history:[]},400)
  await submit({...question,after_request_id:'stale'},409)
  const running=await submit(question)
  assert.equal(running.exchanges[0].status,'running')
  await submit(question)
  await submit({...question,question:'changed'},409)
  await until(async()=> (await call(side)).last_request_id==='side1')
  const answered=await call(side)
  assert.equal(answered.exchanges[0].status,'completed')
  assert.equal(answered.exchanges[0].answer,'WINDOWS_NATIVE_OK')
  assert.ok(!('_provider_state' in answered))
  assert.ok(answered.exchanges[0].activity.some(x=>x.kind==='answer' && x.text==='WINDOWS_NATIVE_OK' && x.status==='completed'))
  assert.equal(held,4)
  await stopServer()
  address=await startServer()
  assert.deepEqual(await call(side),answered)
  await submit(question)
  assert.equal(held,4)
  const second={...question,after_request_id:'side1',request_id:'side2',question:'continue'}
  await submit(second)
  await until(async()=> (await call(side)).last_request_id==='side2')
  assert.equal((await call(side)).exchanges[1].answer,'WINDOWS_NATIVE_OK')
  holdSide=true
  await submit({...question,after_request_id:'side2',request_id:'side3'})
  await until(()=>held===6)
  const stopped=await call(side+'/requests/side3','DELETE')
  assert.equal(stopped.exchanges[2].status,'cancelled')
  const cleared=await call(side+'/'+question.side_chat_id,'DELETE')
  assert.notEqual(cleared.side_chat_id,question.side_chat_id)
  assert.deepEqual(cleared.exchanges,[])
  await submit({...question,side_chat_id:cleared.side_chat_id},409)
  assert.deepEqual((await call(path)).events,journal)
  const externalLog=join(root,'qa-rollouts','external.jsonl')
  const externalRows=[
    {type:'session_meta',payload:{id:cold.provider_session_id,cwd}},
    {type:'event_msg',payload:{type:'user_message',message:'fourth'}},
    {type:'event_msg',payload:{type:'agent_message',message:'WINDOWS_NATIVE_OK'}},
    {type:'event_msg',payload:{type:'user_message',message:'External question'}},
    {type:'event_msg',payload:{type:'agent_message',message:'External answer'}}]
  await mkdir(join(root,'qa-rollouts'),{recursive:true})
  await writeFile(externalLog,externalRows.map(row=>JSON.stringify(row)).join('\n')+'\n',{mode:0o600})
  assert.equal((await call(path+'/import-history','POST',{force:true})).imported,2)
  assert.equal((await call(path+'/import-history','POST',{force:true})).imported,0)
  const mixed=(await call(path)).events
  assert.deepEqual(mixed.slice(0,journal.length),journal)
  assert.equal(mixed.at(-2).text,'External answer')
  console.log('PASS busy import refusal, native timeline alignment and external history append')
  await stopServer()
  address=await startServer()
  assert.deepEqual((await call(path)).events,mixed)
  const fresh={...question,side_chat_id:cleared.side_chat_id,request_id:'side4'}
  await call(side+'/requests/late','DELETE')
  await submit({...fresh,request_id:'late'},409)
  await submit(fresh)
  await until(()=>held===7)
  await stopServer()
  address=await startServer()
  const recovered=await call(side)
  assert.equal(recovered.exchanges[0].status,'interrupted')
  assert.equal(recovered.last_request_id,'side4')
  assert.deepEqual(await submit(fresh),recovered)
  assert.equal(held,7)
  console.log('Side chat fork, restart, resume, duplicate, stop, clear, interruption and isolation checks passed')
  holdSide=false
  const files=path+'/files'
  if(process.env.QA_SCOPED_TOOLS){
    await call('admin/codex/auth/api-key','POST',{},409)
    await call('admin/codex/auth/reload','POST',{unexpected:true},400)
    await call('agent/'+path+'/notifications','POST',{},403)
    const scoped=await call('sessions','POST',{backend:'codex',cwd,model:'gpt-5.5',codex_provider:'custom',
      codex_approval_policy:'never',codex_sandbox_mode:'read-only',provider_jobs_access:'full'})
    const chat='sessions/'+scoped.session.id
    const notify=level=>({helper:'notify',arguments:['--request-id','notice_'+level,'--level',level,'--message-stdin'],stdin:'Hello '+level})
    scopedTools=[notify('normal'),notify('normal'),notify('emergency'),{helper:'chats',arguments:['list']},
      {helper:'jobs',arguments:['create'],stdin:JSON.stringify({title:'Clock',prompt:'test job',timezone:'UTC',enabled:false})},
      {helper:'jobs',arguments:['list']}]
    mcpStep=1
    await call(chat+'/turns','POST',{prompt:'check private tools',client_request_id:'scoped_tool_test'})
    await until(async()=>(await call(chat)).events.some(e=>e.type==='turn_finished'))
    assert.equal(scopedOutputs.length,6)
    assert.match(scopedOutputs[1],/duplicate.*true/)
    assert.match(scopedOutputs[3],/Missing or stale turn authority/)
    assert.match(scopedOutputs[5],/Clock/)
    assert.equal((await call(chat+'/jobs')).jobs.length,1)
    const events=(await call(chat)).events
    assert.equal(events.filter(e=>e.type==='agent_notification').length,1)
    const alert=events.find(e=>e.type==='emergency_alert_raised')
    assert.ok(alert?.emergency_alert_id)
    await stopServer()
    address=await startServer()
    const ack=()=>call(chat+'/emergency/acknowledge','POST',{expected_alert_id:alert.emergency_alert_id})
    assert.equal((await ack()).acknowledged,true)
    assert.equal((await ack()).acknowledged,false)
    console.log('PASS scoped jobs, notifications, duplicate suppression, denied mailbox and alert recovery')
    const child=(await call(chat+'/fork','POST',{title:'Fork QA'})).session
    assert.notEqual(child.id,scoped.session.id)
    const copy='sessions/'+child.id
    assert.ok((await call(copy)).events.some(e=>e.type==='turn_finished'))
    assert.equal((await call(copy+'/jobs')).jobs.length,0)
    console.log('PASS fork history and job isolation')
    assert.equal((await call(chat+'/digest','POST',{detail:'short'})).digest,'WINDOWS_NATIVE_OK')
    const delivery=await call(chat+'/digest/send','POST',{target_session_id:session.session.id})
    await until(async()=>(await call(chat)).events.some(e=>e.type==='handoff_digest_sent'&&e.digest_job_id===delivery.digest_job_id))
    await until(async()=>(await call(path)).events.some(e=>e.type==='turn_finished'&&e.purpose==='handoff_digest_delivery'))
    console.log('PASS digest preview and delivery')
    const settings={backend:'codex',codex_provider:'custom',model:'gpt-5.5',codex_approval_policy:'never'}
    await call('sessions','POST',{...settings,cwd,codex_sandbox_mode:'danger-full-access'},422)
    await call('sessions','POST',{...settings,codex_sandbox_mode:'workspace-write'},422)
    const project=join(cwd,'edit-fixture')
    await mkdir(project)
    const editable=(await call('sessions','POST',{...settings,cwd:project,codex_sandbox_mode:'workspace-write'})).session
    assert.equal(editable.codex_sandbox_mode,'workspace-write')
    const where='sessions/'+editable.id
    editFixture=true
    await call(where+'/turns','POST',{prompt:'apply local fixture patch',client_request_id:'workspace_edit_01'})
    await until(async()=>(await call(where)).events.some(e=>e.type==='turn_finished'))
    assert.equal((await readFile(join(project,'scoped-edit.txt'),'utf8')).trim(),'workspace fixture')
    await until(async()=>(await call(where)).events.some(e=>e.type==='workspace_changes_observed'&&e.diff_files.some(f=>f.path==='scoped-edit.txt')))
    console.log('PASS workspace patch and observed diff')
    await stopServer()
    address=await startServer()
    const resumed=(await call(where)).events
    assert.ok(resumed.some(e=>e.type==='workspace_changes_observed'&&e.diff_files.some(f=>f.path==='scoped-edit.txt')))
    assert.equal((await call(where)).session.codex_sandbox_mode,'workspace-write')
    await call(copy+'/turns','POST',{prompt:'continue fork',client_request_id:'fork_followup_01'})
    await until(async()=>{
      const history=(await call(copy)).events
      const next=history.find(e=>e.type==='turn_started'&&e.client_request_id==='fork_followup_01')
      return next&&history.some(e=>e.run_id===next.run_id&&e.type==='turn_finished'&&e.exit_code===0)
    })
    assert.ok(!(await call(chat)).events.some(e=>e.client_request_id==='fork_followup_01'))
    const immutable=join(cwd,'read-only-fixture')
    await mkdir(immutable)
    const restricted=(await call('sessions','POST',{...settings,cwd:immutable})).session
    assert.equal(restricted.codex_sandbox_mode,'read-only')
    const locked='sessions/'+restricted.id
    editFixture=true
    await call(locked+'/turns','POST',{prompt:'apply local fixture patch',client_request_id:'readonly_patch_01'})
    await until(async()=>(await call(locked)).events.some(e=>e.type==='turn_finished'))
    assert.equal(editFixture,false)
    await assert.rejects(stat(join(immutable,'scoped-edit.txt')),{code:'ENOENT'})
    console.log('PASS persisted edits, resumed independent fork and read-only default')
    return
  }
  const headers={'X-AgentsDock-Token':token}
  const form=new FormData()
  form.append('file',new Blob(['sample text'],{type:'text/plain'}),'资料.txt')
  const uploaded=await fetch('http://'+address+'/api/'+files,{method:'POST',body:form,headers})
  const reply=await uploaded.json()
  assert.equal(uploaded.status,200,JSON.stringify(reply))
  const file=reply.file
  assert.equal(file.filename,'资料.txt')
  assert.equal(file.size,11)
  assert.equal((await call(files+'?content_prefix=text&limit=1')).files[0].id,file.id)
  assert.equal((await call(files+'?content_prefix=image')).total,0)
  assert.equal((await call(files+'/'+file.id+'/event')).event.type,'file_uploaded')
  const other=await call('sessions','POST',{backend:'codex',cwd,model:'gpt-5.5',codex_provider:'custom',
    codex_approval_policy:'never',codex_sandbox_mode:'read-only',provider_jobs_access:'blocked'})
  const {session:blank}=await call('sessions','POST',{backend:'codex',cwd,model:'gpt-5.5',codex_provider:'custom',
    codex_approval_policy:'never',codex_sandbox_mode:'read-only',provider_jobs_access:'blocked'})
  const retire='sessions/'+blank.id+'/discard-empty?expected_updated_at='
  await call(retire+'expired','POST',{},409)
  const blankDir=join(root,'state','sessions',blank.id)
  const marker=join(blankDir,'unexpected')
  await writeFile(marker,'preserve')
  await call(retire+encodeURIComponent(blank.updated_at),'POST',{},409)
  await rm(marker)
  assert.equal((await call(retire+encodeURIComponent(blank.updated_at),'POST',{})).deleted,true)
  await assert.rejects(stat(blankDir),{code:'ENOENT'})
  console.log('PASS conditional retirement, stale version and resource checks')
  const foreign='sessions/'+other.session.id
  const desktop='desktop_test_001'
  const dismiss='/dismiss-empty?placeholder_client_id='+desktop+'&expected_updated_at='
  await call(foreign+dismiss+'stale','POST',{},409)
  await call(path+dismiss+encodeURIComponent(session.session.updated_at),'POST',{},409)
  await call(foreign+dismiss+encodeURIComponent(other.session.updated_at),'POST',{})
  const shown=async client=>(await call('sessions?summary=true&placeholder_client_id='+client)).sessions.some(s=>s.id===other.session.id)
  assert.equal(await shown(desktop),false)
  assert.equal(await shown('desktop_test_002'),true)
  await call(foreign+'/files/'+file.id,'GET',undefined,404)
  await call(foreign+'/turns','POST',{prompt:'foreign',file_ids:[file.id],client_request_id:'foreign_file_test'},404)
  await stopServer()
  address=await startServer()
  assert.equal(await shown(desktop),false)
  console.log('PASS isolated placeholder dismissal and restart')
  for(const suffix of [files+'/'+file.id,'files/'+file.id,path+'/links/file?target='+encodeURIComponent(file.filename)]){
    const url='http://'+address+'/api/'+suffix
    const head=await fetch(url,{method:'HEAD',headers})
    assert.equal(head.status,200)
    assert.equal(head.headers.get('content-length'),'11')
    const res=await fetch(url,{headers:{...headers,Range:'bytes=1-3'}})
    assert.equal(res.status,206)
    assert.equal(await res.text(),'amp')
  }
  await call(path+'/turns','POST',{prompt:'attachment test',file_ids:[file.id],client_request_id:'file_request_test'})
  await until(async()=>sawAttachment&&(await call(path)).events.at(-1).type==='turn_finished')
  assert.deepEqual((await call(path)).events.find(e=>e.type==='turn_started'&&e.prompt==='attachment test').file_ids,[file.id])
  const matches=await call(path+'/search?q=attachment%20test')
  assert.equal(matches.results[0].role,'user')
  const pin=await call(path+'/timeline-event/'+matches.results[0].event_id)
  assert.equal(pin.event.seq,matches.results[0].seq)
  assert.equal((await call(path+'/timeline-event/unknown')).event,null)
  const global=await call('search?q=attachment')
  assert.equal(global.results[0].session_id,session.session.id)
  assert.equal(global.results[0].match_count,1)
  const folders=await call('chats/search?exclude_session_id='+other.session.id)
  assert.equal(folders.chats.length,1)
  assert.deepEqual(await call('connection-addresses'),{version:1,server_identity:folders.server_identity,urls:[]})
  assert.match(folders.server_identity,/^[0-9a-f]{24}$/)
  assert.equal((await call('chats/search')).server_identity,folders.server_identity)
  await call(path+'/search?q=x','GET',undefined,422)
  console.log('PASS session and global search, event anchors and server identity')
  const pins=path+'/pins'
  const message={id:'message:'+pin.event.event_id,kind:'message',eventId:pin.event.event_id,title:'Test',sessionId:session.session.id,createdAt:1}
  const pinPath=pins+'/'+encodeURIComponent(message.id)
  const match=n=>({'If-Match':'"'+n+'"'})
  assert.equal((await call(pins)).revision,0)
  await call(pinPath,'PUT',message,400,{'If-Match':'W/"0"'})
  assert.equal((await call(pinPath,'PUT',message,200,match(0))).revision,1)
  assert.equal((await call(pinPath,'PUT',message,200,match(0))).revision,1)
  const outdated=await call(pinPath,'PUT',{...message,title:'other'},409,match(0))
  assert.equal(outdated.detail.code,'pin_revision_conflict')
  await call(pinPath,'DELETE',undefined,428)
  assert.equal((await call(pinPath,'DELETE',undefined,200,match(1))).revision,2)
  await stopServer()
  address=await startServer()
  assert.equal((await call(pinPath,'PUT',message)).pins.length,0)
  const fp={id:'file:'+file.id,kind:'file',fileId:file.id,sessionId:session.session.id,title:'file',createdAt:2,filename:'not true'}
  const pinned=await call(pins+'/'+encodeURIComponent(fp.id),'PUT',fp,200,match(2))
  assert.equal(pinned.pins[0].filename,file.filename)
  await call(foreign+'/pins/'+encodeURIComponent(fp.id),'PUT',{...fp,sessionId:other.session.id},404)
  console.log('PASS pins, revisions, stale write, deletion, restart and file ownership')
  const tmpQuestions=path+'/side-questions'
  const transient={request_id:'early_1',side_chat_id:'onetime_chat',question:'testing'}
  assert.equal((await call(tmpQuestions+'/early_1','DELETE')).status,'not_found')
  await call(tmpQuestions,'POST',transient,409)
  await call(tmpQuestions,'POST',{...transient,request_id:'late',after_request_id:'lost'},410)
  const beforeTemp=await call(side)
  const initialHeld=held
  const askTemp=()=>call(tmpQuestions,'POST',{...transient,request_id:'joined'})
  const [one,two]=await Promise.all([askTemp(),askTemp()])
  assert.equal(one.answer,'WINDOWS_NATIVE_OK')
  assert.deepEqual(one,two)
  assert.equal(held,initialHeld+1)
  assert.deepEqual(await call(side),beforeTemp)
  await call(tmpQuestions,'POST',{...transient,request_id:'collision'},409)
  await call(path+'/side-chats/onetime_chat','DELETE')
  await call(tmpQuestions,'POST',{...transient,request_id:'closed'},410)
  holdSide=true
  const pendingTemp=call(tmpQuestions,'POST',{...transient,side_chat_id:'cancelchat',request_id:'cancelnow'},409)
  await until(()=>held>initialHeld+1)
  assert.equal((await call(tmpQuestions+'/cancelnow','DELETE')).status,'cancelled')
  await pendingTemp
  const startClose=held
  const closing={...transient,side_chat_id:'closingchat',request_id:'closereq'}
  const waiting=call(tmpQuestions,'POST',closing,409)
  await until(()=>held>startClose)
  await call(path+'/side-chats/closingchat','DELETE')
  await waiting
  await call(tmpQuestions,'POST',closing,409)
  holdSide=false
  console.log('PASS concurrent Side questions, sync isolation, cancellation and stale ids')
  const retained=join(root,'state','code_diffs',session.session.id)
  await mkdir(retained,{recursive:true})
  await writeFile(join(retained,last.run_id+'.patch'),'@@ -1 +1 @@\n-old\n+new\n')
  await writeFile(join(retained,last.run_id+'.observed.json'),JSON.stringify({'src/测试.txt':{before:'旧',after:'新',private:'hidden'}}))
  const diff='/diffs/'+last.run_id
  await call(foreign+diff,'GET',undefined,404)
  await call(path+diff+'/observed-file?path=../outside','GET',undefined,400)
  await call(path+diff+'/observed-file?path=missing','GET',undefined,404)
  assert.deepEqual(await call(path+diff+'/observed-file?path=src/'+encodeURIComponent('测试.txt')),{before:'旧',after:'新'})
  console.log('PASS retained comparison, scope and traversal checks')
  if(checkClient)await checkClient('http://'+address,token,session.session.id,cwd,other.session,last)
  await call(foreign+'/terminal/open','POST',{})
  try {
    await call(foreign+dismiss+encodeURIComponent(other.session.updated_at),'POST',{},409)
    await call(foreign,'PATCH',{archived:true})
    await call(foreign+'/terminal/input','POST',{text:'echo rejected'},409)
    await call(foreign+'/terminal/open','POST',{},409)
    await call(foreign,'PATCH',{archived:false})
  }finally{await call(foreign+'/terminal','DELETE')}
  await call(foreign,'PATCH',{title:'Keep me'})
  assert.equal(await shown(desktop),true)
  console.log('Attachment upload, listing, event, session isolation, restart, ranges, links and provider input passed')
  const original=(await call(path)).events.find(e=>e.type==='turn_started'&&e.prompt==='attachment test')
  const revision='/prompts/'+original.id
  await call(foreign+revision,'PATCH',{prompt:'no'},409)
  await call(path+revision,'PATCH',{prompt:'no',file_ids:['aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa']},404)
  const edited=await call(path+revision,'PATCH',{prompt:'revisedtext',file_ids:[file.id]})
  assert.equal(edited.reply_started,true)
  assert.equal(edited.event.run_id,original.run_id)
  assert.equal(edited.event.replaces_prompt_event_seq,original.seq)
  await until(async()=>{
    const {events}=await call(path)
    const reply=events.find(e=>e.type==='turn_started'&&e.prompt_revision_reply)
    return reply&&events.some(e=>e.type==='turn_finished'&&e.run_id===reply.run_id&&e.exit_code===0)
  })
  await stopServer()
  address=await startServer()
  const revised=(await call(path)).events
  assert.equal(revised.filter(e=>e.prompt==='revisedtext'&&e.type==='prompt_revised').length,1)
  const follow=revised.find(e=>e.type==='turn_started'&&e.prompt_revision_reply)
  assert.equal(follow.prompt,'')
  assert.deepEqual(follow.file_ids,[])
  await call(path+'/prompts/'+follow.id,'PATCH',{prompt:'no'},409)
  console.log('PASS prompt edit, attachment, reply, isolation, restart and hidden duplicate')
  const template={title:'Clock',prompt:'test job',timezone:'UTC',enabled:false}
  await call(foreign+'/jobs','POST',{...template,interval_seconds:-1},400)
  for(const bad of [{cron_expression:'broken'},{timezone:'Fake/Zone',rrule:'FREQ=DAILY'},
    {rrule:'FREQ=DAILY;COUNT=0'},{cron_expression:'* * * * *',interval_seconds:30}]){
    await call(foreign+'/jobs','POST',{...template,...bad},400)
  }
  const calendar=(await call(foreign+'/jobs','POST',{...template,enabled:true,timezone:'Asia/Shanghai',
    cron_expression:'0 9 * * *',first_run_at:'2090-01-01T08:00:00'})).job
  assert.equal(calendar.next_run_at_iso,'2090-01-01T00:00:00Z')
  assert.equal(calendar.schedule_kind,'cron')
  const daily=(await call('jobs/'+calendar.id,'PATCH',{rrule:'RRULE:FREQ=DAILY;COUNT=2',
    next_run_at:'2090-01-01T08:00:00'})).job
  assert.equal(daily.cron_expression,null)
  assert.equal(daily.rrule,'FREQ=DAILY;COUNT=2')
  assert.equal(daily.next_run_at_iso,calendar.next_run_at_iso)
  await call('jobs/'+calendar.id,'DELETE')
  console.log('PASS calendar jobs, local anchor, rule change and invalid schedules')
  const createdJob=(await call(foreign+'/jobs','POST',template)).job
  const jobPath='jobs/'+createdJob.id
  assert.equal((await call(foreign+'/jobs')).jobs.length,1)
  await call(path+'/'+jobPath,'PATCH',{title:'not allowed'},404)
  await call(path+'/'+jobPath,'DELETE',undefined,404)
  assert.equal((await call(foreign+'/'+jobPath,'PATCH',{title:'renamed'})).job.title,'renamed')
  const trigger=await call(jobPath+'/run','POST',{})
  assert.equal(trigger.job.run_count,1)
  assert.ok(trigger.run_id)
  await until(async()=>(await call(foreign)).events.some(e=>e.type==='turn_finished'&&e.job_id===createdJob.id))
  assert.equal((await call(foreign+'/'+jobPath,'DELETE')).deleted,true)
  const pause=(await call(foreign+'/jobs','POST',{...template,enabled:true,interval_seconds:3600})).job
  assert.equal((await call(foreign,'PATCH',{title:'after run',pinned:true})).session.pinned,true)
  assert.equal((await call(foreign,'PATCH',{archived:true})).session.pinned,false)
  await call('jobs/'+pause.id+'/run','POST',{},409)
  await stopServer()
  address=await startServer()
  await call(foreign,'PATCH',{archived:false})
  const paused=(await call(foreign+'/jobs')).jobs[0]
  assert.equal(paused.enabled,false)
  assert.equal(paused.next_run_at,null)
  await call('jobs/'+pause.id,'DELETE')
  console.log('PASS active history metadata, archive pause and unarchive after restart')
  const timed=(await call('jobs','POST',{...template,session_id:other.session.id,enabled:true,interval_seconds:3,max_runs:1})).job
  assert.ok(timed.next_run_at_iso)
  await stopServer()
  address=await startServer()
  const jobList=async()=>(await call('jobs?session_id='+other.session.id)).jobs
  await until(async()=>(await jobList())[0].run_count===1)
  assert.equal((await jobList())[0].enabled,false)
  await until(async()=>(await call(foreign)).events.some(e=>e.type==='turn_finished'&&e.job_id===timed.id))
  await stopServer()
  address=await startServer()
  await sleep(3400)
  assert.equal((await call(foreign)).events.filter(e=>e.type==='turn_started'&&e.job_id===timed.id).length,1)
  const group=(await call(foreign+'/timeline-index')).landmarks.find(l=>l.job_id===timed.id)
  assert.equal(group.kind,'job')
  const history=await call(foreign+'/jobs/'+timed.id+'/runs?timeline_group_id='+encodeURIComponent(group.key))
  assert.equal(history.total,1)
  assert.equal(history.runs[0].job_status,'completed')
  assert.equal(history.runs[0].result_text,'WINDOWS_NATIVE_OK')
  await call(path+'/jobs/'+timed.id+'/runs','GET',undefined,404)
  assert.equal((await call('jobs/'+timed.id,'DELETE')).deleted,true)
  console.log('PASS scheduled job scope, manual admission, restart, interval and run limit')
  const catalog=await call(path+'/provider-commands?refresh=true')
  const skill=catalog.commands.find(v=>v.name==='folio-qa')
  assert.ok(skill,'Expected isolated Codex skill in inventory '+catalog.commands.length+' mode='+catalog.support.mode)
  assert.ok(!JSON.stringify(catalog).includes('SKILL.md'))
  const choice={prompt:'/folio-qa run',skill_selection:{id:skill.id,revision:catalog.revision},
    client_capabilities:['codex_interactive_v1'],client_request_id:'skill_qa_request'}
  await call(path+'/turns','POST',{...choice,client_capabilities:[]},400)
  await call(foreign+'/turns','POST',choice,409)
  await call(path+'/turns','POST',{...choice,prompt:'/folio-qax'},409)
  await call(path+'/turns','POST',{...choice,client_request_id:'skill_qa_real'})
  await until(async()=>{
    const {events}=await call(path)
    const start=events.find(e=>e.type==='turn_started'&&e.client_request_id==='skill_qa_real')
    return start&&events.some(e=>e.type==='turn_finished'&&e.run_id===start.run_id&&e.exit_code===0)
  })
  console.log('PASS Codex skill selection, session scope, prompt and capability checks')
  await writeFile(join(cwd,'observed.txt'),'old\n')
  observeFile=true
  await call(path+'/turns','POST',{prompt:'inspect observed',client_request_id:'observe_text_1'})
  await until(async()=>{
    const events=(await call(path)).events
    const run=events.find(e=>e.client_request_id==='observe_text_1'&&e.type==='turn_started')
    return run&&events.some(e=>e.run_id===run.run_id&&e.type===(commandRejected?'turn_finished':'workspace_changes_observed'))
  })
  const changes=(await call(path)).events.find(e=>e.type==='workspace_changes_observed')
  if(commandRejected){
    assert.equal(changes,undefined)
    console.log('PASS denied CLI command did not attribute a concurrent edit. Successful CLI capture unverified.')
  }else{
    assert.deepEqual(changes.diff_files,[{path:'observed.txt',additions:1,deletions:1,snapshot:true}])
    assert.deepEqual(await call(path+'/diffs/'+changes.run_id+'/observed-file?path=observed.txt'),{before:'old\n',after:'updated\n'})
    console.log('PASS observed concurrent text change during Codex command')
  }
  await call(path+'/inbox?cursor=-1','GET',undefined,400)
  const handoffs=path+'/agent-handoff-routes'
  await call(handoffs,'POST',{target_session_id:session.session.id,alias:'self'},400)
  await call(handoffs,'POST',{target_session_id:other.session.id,alias:'invalid alias'},400)
  const grantInput={target_session_id:other.session.id,alias:'test_route'}
  const addedRoute=(await call(handoffs,'POST',grantInput)).route
  const peerTitle=(await call(foreign)).session.title.trim()||other.session.id
  const beforeToken='🔎 '
  const mention=beforeToken+'@'+peerTitle
  const reference={action:'route',session_id:other.session.id,display_title_snapshot:peerTitle,
    source_text_start:beforeToken.length,source_text_end:mention.length,grant_intent:true}
  const sendMention=(ref,expected)=>call(path+'/turns','POST',{prompt:mention,
    client_request_id:randomUUID(),chat_references:[ref]},expected)
  await sendMention(reference,409)
  assert.equal((await call(handoffs,'POST',grantInput)).route.revision,addedRoute.revision)
  assert.equal((await call(path)).events.filter(e=>e.type==='agent_handoff_route_created').length,1)
  await stopServer()
  address=await startServer()
  assert.equal((await call(handoffs)).routes[0].revision,addedRoute.revision)
  const itemPath=handoffs+'/'+addedRoute.route_id
  const editedRoute=(await call(itemPath,'PATCH',{expected_revision:addedRoute.revision,alias:'renamed'})).route
  await call(itemPath,'PATCH',{expected_revision:addedRoute.revision,alias:'stale'},409)
  await call(foreign+'/agent-handoff-routes','POST',{target_session_id:session.session.id,alias:'return_path'})
  const paired=(await call(handoffs)).routes.find(r=>r.route_id===addedRoute.route_id)
  assert.notEqual(paired.revision,editedRoute.revision)
  await call(itemPath+'?expected_revision='+editedRoute.revision,'DELETE',undefined,409)
  await sendMention({...reference,source_text_start:1},422)
  const mentioned=await sendMention(reference,200)
  await until(async()=>(await call(path)).events.some(e=>e.type==='turn_finished'&&e.run_id===mentioned.run_id))
  assert.deepEqual((await call(path)).events.find(e=>e.type==='turn_started'&&e.run_id===mentioned.run_id).chat_references,[reference])
  await call(itemPath+'?expected_revision='+paired.revision,'DELETE')
  assert.deepEqual((await call(foreign+'/agent-handoff-routes')).routes,[])
  await sendMention(reference,409)
  await call(path+'/inbox?limit=26','GET',undefined,400)
  // A new explicit picker action after revocation must use fresh identities.
  const pickerTurn = await call(path+'/turns','POST',{prompt:mention,client_request_id:randomUUID(),
    client_capabilities:['agent_cross_chat_routes_v2'],chat_references:[reference]})
  await until(async()=>(await call(path)).events.some(e=>e.type==='turn_finished'&&e.run_id===pickerTurn.run_id))
  const freshRoute=(await call(handoffs)).routes.find(r=>r.target_session_id===other.session.id)
  assert.ok(freshRoute && freshRoute.route_id!==addedRoute.route_id)
  const reverseRoute=(await call(foreign+'/agent-handoff-routes')).routes[0]
  assert.equal(reverseRoute.target_session_id,session.session.id)
  // Pair IDs remain private to the session registry.
  const registry=JSON.parse(await readFile(join(root,'state','sessions.json'),'utf8'))
  const stored=registry[session.session.id].provider_cross_chat_routes.find(r=>r.route_id===freshRoute.route_id)
  const reciprocal=registry[other.session.id].provider_cross_chat_routes.find(r=>r.route_id===reverseRoute.route_id)
  assert.ok(stored.pair_id && stored.pair_id===reciprocal.pair_id)
  assert.equal(stored.paired_route_id,reverseRoute.route_id)
  assert.equal(reciprocal.paired_route_id,freshRoute.route_id)
  await call(handoffs+'/'+freshRoute.route_id+'?expected_revision='+freshRoute.revision,'DELETE')
  assert.deepEqual((await call(foreign+'/agent-handoff-routes')).routes,[])
  await call(path+'/inbox?cursor=9223372036854775808','GET',undefined,400)
  assert.deepEqual((await call(path+'/inbox')).messages,[])
  await stopServer()
  const stateFile=join(root,'state','sessions.json')
  const pair='pair_'+'a'.repeat(32),left='route_'+'1'.repeat(32),right='route_'+'2'.repeat(32)
  const source=other.session.id,target=session.session.id
  const grant=(peer,route,reverse)=>[{target_session_id:peer,pair_id:pair,route_id:route,paired_route_id:reverse,
    alias:'peer',revision:'rev_'+'b'.repeat(32),actions:['instruction']}]
  async function configureMail(mode){
    const rows=JSON.parse(await readFile(stateFile,'utf8'))
    rows[target].provider_cross_chat_routes=mode?grant(source,left,right):[]
    rows[source].provider_cross_chat_routes=mode?grant(target,right,left):[]
    rows[source]._revoked_provider_cross_chat_route_ids=mode==='revoked'?[right]:[]
    rows[source].archived=!!mode && mode!=='tools'
    await writeFile(stateFile,JSON.stringify(rows))
  }
  await configureMail('live')
  const db=new DatabaseSync(join(root,'state','cross_chat.sqlite3'))
  try{
    const sql=async p=>readFile(resolve('server/rust/crates',p),'utf8')
    db.exec(await sql('cross_chat/src/schema.sql'))
    for(const [table,col,decl] of JSON.parse(await sql('cross_chat/src/migrations.json'))){
      if(!db.prepare('PRAGMA table_info('+table+')').all().some(row=>row.name===col))
        db.exec('ALTER TABLE '+table+' ADD COLUMN '+col+' '+decl)
    }
    db.exec(await sql('mailbox/src/schema.sql'))
    const queueKeys=['skip','leg','direct','exchange']
    for(const [key,status,auth] of [['queued','queued',right],['active','running',right],['other','queued',left],...queueKeys.map(k=>[k,'queued',left])]){
      db.prepare(`INSERT INTO cross_chat_envelopes
        (id,kind,source_session_id,source_run_id,target_session_id,action,idempotency_key,authorization_kind,authorization_route_id,status,created_at,updated_at)
        VALUES (?,'instruction',?,'pending',?,'instruction',?,'configured_route',?,?, 'ts','ts')`)
        .run(key,source,target,key,auth,status)
      db.prepare(`INSERT INTO cross_chat_exchanges
        (id,requester_session_id,responder_session_id,authorization_source_run_id,authorization_kind,authorization_route_id,status,max_legs,active_leg_id,expires_at,created_at,updated_at)
        VALUES (?,?,?,'pending','configured_route',?,'active',2,?,'expiry','ts','ts')`)
        .run(key,source,target,auth,key)
      db.prepare(`INSERT INTO cross_chat_exchange_legs
        (id,exchange_id,ordinal,source_session_id,source_run_id,target_session_id,kind,expects_reply,response_state,body,body_chars,body_sha256,idempotency_key,status,created_at,updated_at)
        VALUES (?,?,1,?,'pending',?,'request',1,'open','test',4,'digest',?,?,'ts','ts')`)
        .run(key,key,source,target,key,status)
    }
    const log=join(root,'state','sessions',target,'events.jsonl')
    const original=await readFile(log,'utf8')
    const tip=JSON.parse(original.trimEnd().split('\n').at(-1)).seq
    const queued=queueKeys.map((key,i)=>{
      const pairLeg=key==='leg'||key==='exchange'
      const table=pairLeg?'cross_chat_exchange_legs':'cross_chat_envelopes'
      db.prepare('UPDATE '+table+' SET queued_id=? WHERE id=?').run('q_'+key,key)
      const identity=pairLeg?{cross_chat_exchange_id:key,cross_chat_exchange_leg_id:key}:{cross_chat_envelope_id:key}
      return JSON.stringify({type:'turn_queued',id:randomUUID(),seq:tip+i+1,backend:'codex',ts:new Date().toISOString(),
        session_id:target,queued_id:'q_'+key,position:i+1,prompt:'isolated pending handoff',purpose:'cross_chat_handoff_delivery',
        client_request_id:'cross_chat_'+key,source_session_id:source,target_session_id:target,...identity})
    })
    await writeFile(log,original+queued.join('\n')+'\n')
    for(const n of [1,2,3]){
      const mid='mail_'+n,ts=new Date().toISOString()
      db.prepare(`INSERT INTO cross_chat_envelopes
        (id,kind,source_session_id,source_run_id,target_session_id,action,body,idempotency_key,authorization_kind,authorization_pair_id,status,created_at,updated_at,delivery_mode,message_revision,target_body)
        VALUES (?,'instruction',?,'run',?,'instruction','original',?,'configured_route',?,'stored',?,?,'mailbox',?,?)`)
        .run(mid,source,target,mid,pair,ts,ts,n===1?1:0,n===1?'主题🌿':'')
      db.prepare('INSERT INTO chat_mailbox_messages(message_id,source_session_id,target_session_id,pair_id,stored_at) VALUES(?,?,?,?,?)')
        .run(mid,source,target,pair,ts)
      if(n===3)db.prepare('UPDATE chat_mailbox_messages SET read_at=? WHERE message_id=?').run(ts,mid)
    }
  }finally{db.close()}
  address=await startServer()
  const mailPage=await call(path+'/inbox?limit=1')
  const skip=(key,identity,status=200)=>call(path+'/queue/q_'+key+'/skip-cross-chat-delivery','POST',identity,status)
  await skip('skip',{cross_chat_envelope_id:'other'},409)
  await skip('skip',{cross_chat_envelope_id:'skip',cross_chat_exchange_id:'leg'},422)
  await call(path+'/queue/q_skip/run-now','POST',{},409)
  await call(path+'/queue/q_skip','DELETE',undefined,409)
  assert.equal((await skip('skip',{cross_chat_envelope_id:'skip'})).remaining,3)
  await skip('skip',{cross_chat_envelope_id:'skip'},409)
  await skip('leg',{cross_chat_exchange_id:'leg',cross_chat_exchange_leg_id:'other'},409)
  assert.equal((await call(path+'/agent-handoff-routes')).max_routes,16)
  assert.equal((await call(foreign+'/agent-handoff-routes')).routes[0].target.unavailable_reason,'source_archived')
  assert.equal(mailPage.messages[0].body,'主题🌿')
  assert.equal(mailPage.messages[0].body_chars,3)
  assert.equal(mailPage.senders[0].unread_count,2)
  assert.deepEqual((await call(foreign+'/inbox')).messages,[])
  await call(foreign+'/inbox/mail_1','DELETE',undefined,404)
  if(checkInbox)await checkInbox('http://'+address,token,target)
  else {
    await skip('leg',{cross_chat_exchange_id:'leg',cross_chat_exchange_leg_id:'leg'})
    await call('cross-chat/handoffs/direct/cancel','POST',{})
    await call('cross-chat/exchanges/exchange/cancel','POST',{})
    await call(path+'/inbox/mail_1','DELETE')
    await call('cross-chat/handoffs/mail_2/cancel','POST',{})
  }
  const messages='cross-chat/handoffs/'
  await call('cross-chat/exchanges/exchange/cancel','POST',{})
  await call('cross-chat/exchanges/missing/cancel','POST',{},404)
  const queueEvents=(await call(path)).events
  assert.equal(queueEvents.filter(e=>e.type==='turn_unqueued'&&e.purpose==='cross_chat_handoff_delivery').length,4)
  assert.deepEqual(queueEvents.filter(e=>e.type==='turn_unqueued'&&e.reason==='cross_chat_delivery_skipped').map(e=>e.queued_id),['q_skip','q_leg'])
  assert.equal(queueEvents.filter(e=>e.type==='cross_chat_exchange_cancelled'&&e.exchange_id==='exchange').length,1)
  assert.equal(queueEvents.filter(e=>e.type==='turn_started'&&e.prompt==='isolated pending handoff').length,0)
  console.log('PASS exact queued envelope and exchange removal, stale IDs and duplicate cancellation')
  await call(messages+'missing','GET',undefined,404)
  await call('cross-chat/exchanges/missing','GET',undefined,404)
  await call(messages+'mail_1/cancel','POST',{},409)
  await call(messages+'mail_3/cancel','POST',{},409)
  await call(messages+'mail_2/cancel','POST',{})
  for(const [mid,state] of [['mail_1','deleted'],['mail_2','cancelled'],['mail_3','read']]){
    assert.equal((await call(messages+mid)).handoff.inbox_state,state)
  }
  const cancellations=async owner=>(await call(owner)).events.filter(e=>e.type==='chat_conversation_message_cancelled')
  assert.equal((await cancellations(path)).length,1)
  assert.equal((await cancellations(foreign)).length,1)
  await call(path+'/inbox/mail_1','DELETE')
  const deletedMail=async owner=>(await call(owner)).events.filter(e=>e.type==='chat_conversation_message_deleted')
  assert.equal((await deletedMail(path)).length,1)
  assert.equal((await deletedMail(path))[0].handoff_preview,'主题🌿')
  assert.equal((await deletedMail(foreign))[0].handoff_preview,'original')
  await stopServer()
  const interrupted=new DatabaseSync(join(root,'state','cross_chat.sqlite3'))
  interrupted.exec("UPDATE cross_chat_envelopes SET lifecycle_status='' WHERE id='mail_2'")
  interrupted.exec("UPDATE cross_chat_exchanges SET lifecycle_status='' WHERE id='exchange'; UPDATE cross_chat_exchange_legs SET lifecycle_status='' WHERE id='leg'")
  interrupted.exec("UPDATE cross_chat_envelopes SET lifecycle_status='mailbox_received' WHERE id='mail_1'")
  interrupted.close()
  await configureMail('revoked')
  address=await startServer()
  assert.equal((await deletedMail(path)).length,1)
  assert.equal((await deletedMail(foreign)).length,1)
  assert.deepEqual((await call(path+'/inbox')).messages,[])
  await stopServer()
  const restored=new DatabaseSync(join(root,'state','cross_chat.sqlite3'))
  assert.equal(restored.prepare("SELECT lifecycle_status FROM cross_chat_exchange_legs WHERE id='leg'").get().lifecycle_status,'cancelled')
  assert.equal(restored.prepare("SELECT lifecycle_status FROM cross_chat_exchanges WHERE id='exchange'").get().lifecycle_status,'cancelled')
  assert.equal(restored.prepare("SELECT lifecycle_status FROM cross_chat_envelopes WHERE id='mail_2'").get().lifecycle_status,'cancelled')
  for(const table of ['cross_chat_envelopes','cross_chat_exchange_legs','cross_chat_exchanges']){
    const status=key=>restored.prepare('SELECT status FROM '+table+' WHERE id=?').get(key).status
    assert.equal(status('queued'),'cancelled')
    assert.equal(status('active'),table==='cross_chat_exchanges'?'active':'running')
    assert.equal(status('other'),table==='cross_chat_exchanges'?'active':'queued')
  }
  console.log('PASS route retirement preserves running and unrelated work')
  assert.equal(restored.prepare("SELECT lifecycle_status FROM cross_chat_envelopes WHERE id='mail_1'").get().lifecycle_status,'mailbox_deleted')
  restored.close()
  await configureMail('tools')
  address=await startServer()
  await call('agent/provider-tools/mcp','POST',{jsonrpc:'2.0',id:1,method:'tools/list'},403)
  mcpStep=1
  const prior=(await call(path)).events.length
  await call(path+'/turns','POST',{prompt:'check chat routes',client_request_id:'mcp_routes_qa'})
  await until(async()=>(await call(path)).events.slice(prior).some(e=>e.type==='turn_finished'))
  assert.equal(mcpStep,5)
  assert.ok(foundRoute)
  const sent=(await call(foreign+'/inbox')).messages
  assert.equal(sent.length,1)
  assert.equal(sent[0].body,'Native mailbox 测试')
  if(checkInbox)await checkInbox('http://'+address,token,source,true)
  const verifyMailEvents=async()=>{
    for(const [where,kind] of [[path,'registered'],[foreign,'received']]){
      assert.equal((await call(where)).events.filter(e=>e.type==='chat_conversation_message_'+kind&&e.message_id===sent[0].message_id).length,1)
    }
  }
  await verifyMailEvents()
  await stopServer()
  const pendingMail=new DatabaseSync(join(root,'state','cross_chat.sqlite3'))
  assert.equal(pendingMail.prepare("UPDATE cross_chat_envelopes SET lifecycle_status='mailbox_registration_pending' WHERE id=?").run(sent[0].message_id).changes,1)
  pendingMail.close()
  address=await startServer()
  await verifyMailEvents()
  assert.equal((await call(foreign+'/inbox')).messages.length,1)
  console.log('PASS Codex private MCP chat discovery, send and replay')
  sender=target
  mcpStep=1
  const beforeRead=(await call(foreign)).events.length
  await call(foreign+'/turns','POST',{prompt:'check unread senders',client_request_id:'mcp_inbox_qa'})
  await until(async()=>(await call(foreign)).events.slice(beforeRead).some(e=>e.type==='turn_finished'))
  assert.equal(mcpStep,5)
  assert.equal(reads,2)
  assert.equal((await call(foreign+'/inbox')).senders[0].unread_count,0)
  const verifyReadEvents=async()=>{
    for(const where of [path,foreign]){
      const receipts=(await call(where)).events.filter(e=>e.type==='chat_conversation_message_read'&&e.message_id===sent[0].message_id)
      assert.equal(receipts.length,1)
      assert.equal(receipts[0].inbox_state,'read')
      assert.ok(receipts[0].read_at)
    }
  }
  await verifyReadEvents()
  await stopServer()
  const pendingRead=new DatabaseSync(join(root,'state','cross_chat.sqlite3'))
  assert.equal(pendingRead.prepare('UPDATE chat_mailbox_messages SET read_event_published=0 WHERE message_id=?').run(sent[0].message_id).changes,1)
  pendingRead.close()
  address=await startServer()
  await verifyReadEvents()
  console.log('PASS Codex mailbox unread sender, explicit read and receipt replay')
  await stopServer()
  await configureMail('live')
  address=await startServer()
  assert.equal((await call(path+'/inbox')).messages.length,1)
  assert.equal((await cancellations(path)).length,1)
  console.log('PASS mailbox cancellation, read protection, recovery and event deduplication')
  await call(handoffs+'/'+left+'?expected_revision=rev_'+'b'.repeat(32),'DELETE')
  assert.deepEqual((await call(handoffs)).routes,[])
  assert.deepEqual((await call(foreign+'/agent-handoff-routes')).routes,[])
  assert.deepEqual((await call(path+'/inbox')).messages,[])
  await stopServer()
  const revokedRows=JSON.parse(await readFile(stateFile,'utf8'))
  assert.ok(revokedRows[source]._revoked_provider_cross_chat_route_ids.includes(right))
  assert.ok(revokedRows[target]._revoked_provider_cross_chat_route_ids.includes(left))
  console.log('PASS durable reciprocal route removal and inbox visibility')
  await configureMail(null)
  address=await startServer()
  console.log('PASS mailbox archived sender, edit projection, unread counts and revocation')
  const doomed=(await call(foreign+'/jobs','POST',{...template,interval_seconds:3600})).job
  await call(foreign+'/side-chat')
  const res=await fetch('http://'+address+'/api/'+foreign+'/files',{method:'POST',body:form,headers})
  assert.ok(res.ok)
  const attachment=(await res.json()).file
  const owned=join(root,'state','files',attachment.id)
  await stat(owned)
  assert.equal((await call(foreign+'/terminal/open','POST',{cwd})).created,true)
  assert.equal((await call(foreign+'/terminal/action','POST',{action:'new-window'})).windows.length,2)
  const deletion=await call(foreign,'DELETE')
  assert.equal(deletion.deleted,true)
  assert.equal(deletion.deleted_jobs,1)
  assert.equal(deletion.cleanup_pending,false)
  await call(foreign+'/terminal/windows','GET',undefined,404)
  await assert.rejects(stat(owned),{code:'ENOENT'})
  await assert.rejects(stat(join(root,'state','sessions',other.session.id)),{code:'ENOENT'})
  await call(foreign+'/side-chat','GET',undefined,404)
  assert.equal((await call(foreign,'DELETE')).deleted,false)
  await stopServer()
  address=await startServer()
  await call(foreign,'GET',undefined,404)
  assert.ok(!(await call('jobs')).jobs.some(j=>j.id===doomed.id))
  assert.equal((await call(path)).session.id,session.session.id)
  await stat(join(root,'state','files',file.id))
  console.log('PASS delete active refusal, idle cleanup, retry, restart and other chat preservation')
  {
  const connection='admin/provider-connections/claude'
  const inventory='admin/provider-models/claude'
  const before=await call(connection)
  const creds={base_url:new URL(base_url).origin+'/fixture/claude',api_key:key,model:'alpha',protocol:'anthropic',auth_header:'x-api-key'}
  const binding=(await call(connection,'PUT',{...creds,expected_revision:before.revision})).configuration
  await stopServer()
  const directory=join(root,'state','admin','provider-connections')
  const pinned='a'.repeat(32)
  await writeFile(join(directory,'claude-'+pinned+'.json'),await readFile(join(directory,'claude.json')),{mode:0o600})
  const snapshot=JSON.parse(await readFile(stateFile,'utf8'))
  const imported=randomUUID().replaceAll('-','')
  snapshot[imported]={id:imported,cwd,backend:'claude',provider_connection:'custom',provider_connection_revision:pinned}
  await writeFile(stateFile,JSON.stringify(snapshot))
  address=await startServer()
  const listing=inventory+'?session_id='+imported
  assert.equal((await call(listing)).default_model,'alpha')
  const changed=await call(inventory,'PUT',{expected_revision:binding.revision,model:'beta'})
  assert.equal((await call(inventory)).default_model,'beta')
  assert.equal((await call(listing)).default_model,'alpha')
  const tombstone=await call(connection,'DELETE',{expected_revision:changed.revision})
  await call(listing,'GET',undefined,409)
  const different=(await call(connection,'PUT',{...creds,base_url:creds.base_url+'/different',expected_revision:tombstone.revision})).configuration
  await call(listing,'GET',undefined,409)
  await call(connection,'PUT',{...creds,expected_revision:different.revision})
  assert.equal((await call(listing)).default_model,'alpha')
  console.log('PASS imported chat immutable binding, revocation, wrong endpoint and exact reconnect')
  }
  assert.equal((await call(provider,'DELETE')).configured,false)
  console.log('Native send, queue, stop, timeline, restart and retry checks passed')
} finally {
  await stopServer()
  endpoint.closeAllConnections()
  endpoint.close()
  await rm(root,{recursive:true,force:true,maxRetries:10})
}
}
if(!process.versions.electron)exerciseCodex(...process.argv.slice(2,4)).catch(e=>{console.error(e);process.exitCode=1})
