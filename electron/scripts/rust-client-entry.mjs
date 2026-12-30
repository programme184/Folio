import {createServer as tcpServer} from 'node:net'
import {once,on} from 'node:events'
import {pathToFileURL} from 'node:url'
import {app} from 'electron'
import {AgentServerClient} from '../src/main/server-client'
import {exerciseCodex} from '../../scripts/test-rust-codex-windows.mjs'
import assert from 'node:assert/strict'
import {writeFile,open} from 'node:fs/promises'
import {join} from 'node:path'
app.setPath('userData', process.env.QA_PROFILE)
async function checkProviders(url,token,origin,key){
 const client=new AgentServerClient(url,token)
 assert.deepEqual(await client.providerAccount('claude'),{backend:'claude',source:'local_profile',email:'local@example.invalid',plan_type:'qa'})
 assert.equal((await client.providerAccount('opencode')).source,'unavailable')
 if(process.env.QA_CURSOR_FIXTURE){
   assert.deepEqual(await client.providerAccount('cursor'),{backend:'cursor',source:'cli',email:'fixture@example.invalid',plan_type:'Pro'})
   const result=await client.providerConnectionRequest('cursor','save',{base_url:'https://api2.cursor.sh',api_key:key,protocol:'cursor',auth_header:'bearer',model:null,expected_revision:0})
   assert.equal(result.status,'verified')
   const models=await client.customModels('cursor')
   assert.ok(!JSON.stringify(models).includes(key))
   assert.equal(models.models[0].label,'Automatic')
   assert.ok(models.models.some(m=>m.value==='alpha'))
   await client.providerConnectionRequest('cursor','forget',{expected_revision:1})
   console.log('PASS Cursor isolated CLI fixture, key redaction and account projection')
 }
 for(const [b,protocol,auth_header] of [['claude','anthropic','x-api-key'],['opencode','chat_completions','bearer'],['gemini','gemini','x-goog-api-key']]){
   const action=async(method,data)=>{const result=await client.providerConnectionRequest(b,method,data);return ['get','forget'].includes(method)?result.configuration:result}
   const initial=await action('get')
   assert.equal(initial.configured,false)
   const fields={base_url:origin+'/fixture/'+b,model:null,api_key:key,protocol,auth_header,expected_revision:0}
   const reply=await action('save',fields)
   assert.equal(reply.status,b==='opencode'?'model_required':'verified')
   assert.ok(!JSON.stringify(reply).includes(key))
   const catalog=await client.customModels(b)
   assert.deepEqual(catalog.models.map(m=>m.value),['alpha','beta'])
   assert.equal(catalog.revision,1)
   const change={model:'alpha',expected_revision:1}
   assert.equal((await client.checkCustomModel(b,change)).status,'verified')
   assert.equal((await client.checkCustomModel(b,{...change,model:'missing'})).status,'model_unavailable')
   const saved=await client.customModels(b,change)
   assert.equal(saved.default_model,'alpha')
   await assert.rejects(client.customModels(b,change))
   const status=await action('get')
   assert.equal(status.checked_at,reply.configuration.checked_at)
   assert.equal(status.last_result,reply.status)
   await assert.rejects(action('forget',{expected_revision:1}),/STALE/)
   assert.equal((await action('check',{expected_revision:2})).status,'verified')
   assert.equal((await action('save',{...fields,expected_revision:3,model:'alpha',api_key:key+'-invalid'})).status,'authentication_failed')
   assert.equal((await action('get')).revision,3)
   if(b==='opencode')assert.equal((await action('save',{...fields,protocol:'responses',model:'beta',expected_revision:3})).status,'verified')
   const forgotten=await action('forget',{expected_revision:b==='opencode'?4:3})
   assert.equal(forgotten.configured,false)
   await assert.rejects(client.customModels(b))
   console.log('PASS Electron provider settings, scoped model check and forget',b)
 }
}
async function checkIntelligence(client,id,cwd){
 const info=await client.workspaceIntelligenceStatus(id)
 assert.equal(info.root,cwd)
 assert.equal(info.root_uri,pathToFileURL(cwd).href)
 assert.deepEqual(info.languages.map(l=>l.id),['python','typescript'])
 for(const language of info.languages){
   if(!language.available){
     assert.ok(language.install_hint)
     console.log('SKIP language server unavailable',language.id)
     continue
   }
   const python=language.id==='python'
   const uri=info.root_uri+(python?'/unsaved.py':'/unsaved.ts')
   const exercise=async name=>{
     const ws=client.workspaceIntelligenceSocket(id,language.id)
     const closed=once(ws,'close')
     try{
       await once(ws,'open',{signal:AbortSignal.timeout(5000)})
       assert.equal(ws.protocol,'agentsdock-intelligence-v1')
       const send=(method,params,id)=>ws.send(JSON.stringify({jsonrpc:'2.0',id,method,params}))
       const request=async(id,method,params)=>{
         const messages=on(ws,'message',{signal:AbortSignal.timeout(20000)})
         send(method,params,id)
         for await(const [raw] of messages){
           const msg=JSON.parse(String(raw))
           if(msg.type==='intelligence_error')throw new Error(msg.message)
           if(msg.method&&msg.id!=null){
             ws.send(JSON.stringify({jsonrpc:'2.0',id:msg.id,result:msg.method==='workspace/configuration'?msg.params.items.map(()=>null):null}))
           }else if(msg.id===id){
             assert.ok(!msg.error,msg.error?.message)
             return msg.result
           }
         }
       }
       const init=await request(1,'initialize',{processId:123456789,rootUri:'file:///wrong',rootPath:'/wrong',capabilities:{},initializationOptions:{tsserver:{useSyntaxServer:'never',path:'invalid'}}})
       assert.ok(init.capabilities.documentSymbolProvider)
       send('initialized',{})
       send('textDocument/didOpen',{textDocument:{uri,languageId:language.id,version:1,text:python?'def '+name+'():\n    return "测试"\n':'function '+name+'(){return "测试"}'}})
       const symbols=await request(2,'textDocument/documentSymbol',{textDocument:{uri}})
       assert.deepEqual(symbols.map(s=>s.name),[name])
     }finally{
       ws.close()
       await closed
     }
   }
   await Promise.all([exercise('alphaBuffer'),exercise('betaBuffer')])
   console.log('PASS Electron isolated unsaved symbols',language.id)
 }
}
async function check(url,token,id,cwd,blank,last){
 const client=new AgentServerClient(url,token)
 await checkIntelligence(client,id,cwd)
 const disposable=await client.createSession({backend:'codex',cwd,model:'gpt-5.5',codex_provider:'custom',
   codex_approval_policy:'never',codex_sandbox_mode:'read-only',provider_jobs_access:'blocked'})
 const policy={alias:'qa_peer',target_session_id:id,actions:['request_reply','instruction']}
 const created=await client.createAgentHandoffRoute(disposable.id,policy)
 assert.deepEqual(created.actions,['instruction','request_reply'])
 assert.equal((await client.createAgentHandoffRoute(disposable.id,policy)).route_id,created.route_id)
 const updated=await client.updateAgentHandoffRoute(disposable.id,created.route_id,{alias:'qa_peer',expected_revision:created.revision})
 assert.notEqual(updated.revision,created.revision)
 await assert.rejects(client.deleteAgentHandoffRoute(disposable.id,created.route_id,created.revision),e=>e.status===409)
 assert.equal((await client.deleteAgentHandoffRoute(disposable.id,created.route_id,updated.revision)).deleted,true)
 assert.deepEqual((await client.agentHandoffRoutes(disposable.id)).routes,[])
 console.log('PASS Electron route retry, same-value revision rotation, stale deletion and revocation')
 assert.equal(await client.deleteSession(disposable.id),true)
 assert.equal(await client.deleteSession(disposable.id),false)
 console.log('PASS Electron delete and idempotent retry')
 const echo=tcpServer(conn=>{conn.on('error',()=>{});conn.pipe(conn)})
 echo.listen(0,'127.0.0.1')
 await once(echo,'listening')
 const port=echo.address().port
 const exchange=async (socket,bytes)=>{
   const ctrl=new AbortController()
   const timer=setTimeout(()=>ctrl.abort(),5000)
   const signal=ctrl.signal
   try{
     const closed=once(socket,'close',{signal})
     closed.catch(()=>{})
     await once(socket,'open',{signal})
     if(bytes){
       const message=once(socket,'message',{signal})
       socket.send(bytes)
       const [event]=await message
       assert.deepEqual([...new Uint8Array(event.data)],[...bytes])
       socket.send('text rejected')
     }
     return (await closed)[0].code
   }finally{clearTimeout(timer);socket.close()}
 }
 try{
   assert.equal(await exchange(client.portTunnelSocket(id,port),new Uint8Array([0,1,255,7])),4406)
   assert.equal(await exchange(new AgentServerClient(url,'invalid').portTunnelSocket(id,port)),4401)
   console.log('PASS Electron loopback binary tunnel, text and invalid token rejection')
 }finally{echo.close()}
 const side={side_chat_id:'ephemeral_chat',request_id:'first_qa',question:'test temporary'}
 const first=await client.askSideQuestion(id,side)
 assert.equal(first.answer,'WINDOWS_NATIVE_OK')
 assert.deepEqual(await client.askSideQuestion(id,side),first)
 const nextSide=await client.askSideQuestion(id,{...side,request_id:'next_qa',after_request_id:side.request_id,question:'continue'})
 assert.equal(nextSide.answer,'WINDOWS_NATIVE_OK')
 await client.closeSideChat(id,side.side_chat_id)
 assert.equal((await client.cancelSideQuestion(id,'missing_qa')).status,'not_found')
 console.log('PASS Electron temporary Side chat, replay, follow-up, close and early cancel')
 const children=await client.subagents(id)
 assert.equal(children.active_count,0)
 assert.deepEqual(children.subagents,[])
 console.log('PASS Electron native descendant listing without synthetic children')
 const auth=await client.codexAuth()
 assert.ok(auth.available)
 assert.equal(auth.auth_mode,'apiKey')
 assert.equal(auth.email,null)
 const picker=(await client.runtimeCatalog(true)).backends.codex
 assert.equal(picker.custom_provider.model,'gpt-5.5')
 assert.equal(picker.custom_provider.configured,true)
 assert.equal(picker.diagnostic.status,'ready')
 assert.ok(picker.models.length>1)
 console.log('PASS Electron Codex account and model inventory',picker.models.length)
 const catalog=await client.providerCommands(id,true)
 assert.ok(catalog.support.available)
 assert.ok(catalog.commands.some(c=>c.invocation==='/folio-qa'))
 console.log('PASS Electron native skill discovery')
 const addresses=await client.connectionAddresses()
 assert.match(addresses.server_identity,/^[0-9a-f]{24}$/)
 assert.deepEqual(addresses.urls,[])
 console.log('PASS Electron loopback sharing address filter')
 assert.equal(await client.codeDiff(id,last.run_id),'@@ -1 +1 @@\n-old\n+new\n')
 assert.deepEqual(await client.observedTurnFile(id,last.run_id,'src/测试.txt'),{before:'旧',after:'新'})
 console.log('PASS Electron retained patch and observed file read')
 const quota=await client.providerUsage('codex',id,true)
 assert.equal(quota.reason,'custom_endpoint')
 assert.equal(quota.account_kind,'custom')
 assert.equal((await client.providerUsage('claude',id)).reason,'selection_changed')
 console.log('PASS Electron quota source and account isolation')
 assert.ok((await client.codexRuntime(id)).persisted_thread)
 assert.ok((await client.loadCodexThread(id)).thread_loaded)
 console.log('PASS Electron Codex thread load and status')
 assert.equal((await client.codexGoal(id)).goal,null)
 assert.ok(Array.isArray(await client.codexPermissionProfiles(id)))
 console.log('PASS Electron goal read and permission profiles')
 assert.deepEqual(await client.codexBackgroundTerminals(id),{supported:true,terminals:[]})
 assert.equal(await client.cleanCodexBackgroundTerminals(id,{confirmed:true}),true)
 console.log('PASS Electron background terminal list and cleanup after restart')
 assert.equal((await client.codexServerSubagents()).max_concurrent_threads_per_session,4)
 assert.equal((await client.setCodexServerSubagents(null)).max_concurrent_threads_per_session,null)
 console.log('PASS Electron Codex server thread limit and reset')
 const second=new AgentServerClient(url,token,{placeholderClientId:'desktop_test_002'})
 assert.ok((await second.sessions()).some(s=>s.id===blank.id))
 assert.equal(await second.discardEmptySession(blank.id,blank.updated_at),true)
 assert.ok(!(await second.sessions()).some(s=>s.id===blank.id))
 assert.ok((await client.sessions()).some(s=>s.id===blank.id))
 console.log('PASS Electron per-device dismissal')
 const connect=async (replay)=>{
   let data='',connected=false
   const term=client.terminal(id,{columns:100,rows:31,cwd},(chunk,receipt)=>{
     data+=chunk
     if(receipt)term.acknowledge(receipt)
   },event=>{connected=event.state==='connected'})
   try{
     const wait=async predicate=>{
       for(let i=0;i<150;i++){
         if(predicate())return
         await new Promise(r=>setTimeout(r,100))
       }
       throw Error('Terminal timed out: '+predicate)
     }
     await wait(()=>connected)
     if(!replay){
       term.resize(93,32)
       term.write(process.platform==='win32'?"Write-Output ('FOLIO_' + (321+456))\r":'echo FOLIO_$((321+456))\r')
     }
     await wait(()=>data.includes('FOLIO_777'))
   }finally{term.close()}
 }
 try{
   await connect(false)
   await connect(true)
   assert.equal((await client.terminalWindows(id)).windows.length,1)
   const pane=(await client.tmux(id)).find(p=>p.active&&p.linked)
   assert.ok(pane)
   assert.match(await client.captureTmux(id,pane.pane_id),/FOLIO_777/)
   assert.equal((await client.terminalAction(id,'new-window')).windows.length,2)
   const panes=await client.tmux(id,true)
   assert.ok(panes.some(p=>p.pane_id===pane.pane_id&&!p.active))
   assert.match(await client.captureTmux(id,pane.pane_id,2001),/FOLIO_777/)
   await client.deleteTerminal(id)
   await assert.rejects(client.captureTmux(id,pane.pane_id))
   console.log('PASS Electron active and inactive pane capture and stale rejection')
 }finally{await client.deleteTerminal(id)}
 console.log('PASS Electron PTY stream, detach, replay and new window')
 const job=await client.createJob({session_id:id,title:'temporary',prompt:'job',interval_seconds:3600,enabled:false})
 assert.ok((await client.jobs()).some(j=>j.id===job.id))
 assert.equal((await client.updateJob(job.id,{title:'changed'})).title,'changed')
 assert.equal((await client.updateJob(job.id,{cron_expression:'15 8 * * *'})).schedule_kind,'cron')
 await client.runJob(job.id)
 let status
 for(let i=0;i<120;i++){
   status=(await client.jobRuns(id,job.id)).runs[0]?.job_status
   if(status==='completed')break
   await new Promise(r=>setTimeout(r,100))
 }
 assert.equal(status,'completed')
 assert.equal(await client.deleteJob(job.id),true)
 console.log('PASS Electron create, list, change interval to cron, run, history and delete')
 const hits=await client.searchTimeline(id,'attachment test')
 assert.equal(hits.length,1)
 assert.equal((await client.findTimelineEvent(id,hits[0].event_id)).seq,hits[0].seq)
 assert.equal((await client.searchSessions('attachment test'))[0].session_id,id)
 assert.equal((await client.searchAgentHandoffTargets('',id)).chats.length,1)
 console.log('PASS Electron search, title selection and event anchor')
 assert.equal((await client.processes(id)).active,false)
 const trace=await client.runTrace(id,last.run_id,last.seq)
 assert.ok(trace.next_after===last.seq)
 console.log('PASS Electron process and run trace')
 const pins=await client.pinnedItems(id)
 const msg={id:'message:'+hits[0].event_id,sessionId:id,eventId:hits[0].event_id,title:'test',kind:'message',createdAt:Date.now()}
 const pinned=await client.putPinnedItem(msg,pins.revision)
 assert.equal(pinned.pins[0].id,msg.id)
 const removed=await client.removePinnedItem(id,msg.id,pinned.revision)
 assert.equal(removed.pins.length,1)
 console.log('PASS Electron message and file pins')
 await assert.rejects(client.rollbackCodexThread(id,{num_turns:1,confirmed:false}),err=>err.status===400)
 try{
   const rollback=await client.rollbackCodexThread(id,{num_turns:1,confirmed:true})
   assert.equal(rollback.accepted,true)
   assert.ok(rollback.thread.id)
   console.log('PASS Electron confirmed provider context rollback')
 }catch(error){
   assert.equal(error.status,501)
   assert.match(error.detail,/does not support thread\/rollback/)
   console.log('UNSUPPORTED CLI thread/rollback. Explicit rejection verified.')
 }
 assert.equal((await client.searchTimeline(id,'attachment test')).length,1)
 assert.equal((await client.reloadProvider(id)).action,'unloaded')
 assert.equal((await client.reloadProvider(id)).action,'already_unloaded')
 assert.equal((await client.loadCodexThread(id)).thread_loaded,true)
 console.log('PASS Electron unload, idle repeat and reload')
 const edit=await client.revisePrompt(id,hits[0].event_id,'',[])
 assert.equal(edit.replyStarted,false)
 assert.equal(edit.event.replaces_prompt_event_id,hits[0].event_id)
 assert.equal((await client.searchTimeline(id,'attachment test')).length,0)
 console.log('PASS Electron erase prompt and update search without resending')
 const name='中文 01.txt',path=join(cwd,name)
 await writeFile(path,'hello')
 const uploaded=await client.upload(id,path)
 assert.equal(uploaded.filename,name)
 const f=await open(path)
 let next
 try{next=await client.uploadOpened(id,{fd:f.fd,filename:name,byteSize:5})}finally{await f.close()}
 assert.equal(next.filename,name)
 assert.equal((await client.files(id)).total,3)
 assert.equal((await client.fileEvent(id,next.id)).file.id,next.id)
 await client.sendTurn(id,'inspect file',[next.id],'gpt-5.5',null,[],[],[],undefined,'attached_electron_test')
 console.log('PASS Electron upload, uploadOpened, files and event and send')
}
async function checkInbox(url,token,id,received=false){
 const client=new AgentServerClient(url,token)
 const first=await client.chatInbox(id,null,1)
 if(received){
   assert.equal(first.messages[0].body,'Native mailbox 测试')
   assert.equal(first.senders[0].unread_count,1)
   return
 }
 const routes=await client.agentHandoffRoutes(id)
 assert.equal(routes.max_routes,null)
 assert.equal(routes.routes[0].target.unavailable_reason,'target_archived')
 assert.equal(routes.routes[0].target.available,false)
 assert.ok(!('pair_id' in routes.routes[0]))
 assert.equal(first.messages[0].message_edited_by_user,true)
 assert.equal(first.has_more,true)
 const next=await client.chatInbox(id,first.next_cursor,1)
 assert.equal(next.messages[0].body,'original')
 assert.equal(next.has_more,true)
 const lastPage=await client.chatInbox(id,next.next_cursor,1)
 assert.equal(lastPage.has_more,false)
 assert.equal(lastPage.messages[0].state,'read')
 const info=await client.crossChatHandoff('mail_1')
 assert.equal(info.body,'original')
 assert.equal(info.target_body,'主题🌿')
 assert.equal(info.message_revision,1)
 assert.ok(!('source_user_instruction' in info))
 const exchange=await client.crossChatExchange('active')
 assert.ok(await client.skipQueuedCrossChatDelivery(id,'q_leg',{cross_chat_exchange_id:'leg',cross_chat_exchange_leg_id:'leg'}))
 assert.equal((await client.cancelCrossChatHandoff('direct')).status,'cancelled')
 const stopped=await client.cancelCrossChatExchange('exchange')
 assert.equal(stopped.status,'cancelled')
 assert.equal(stopped.legs[0].response_state,'closed')
 assert.equal(exchange.legs[0].expects_reply,true)
 assert.equal(exchange.legs[0].body,'test')
 assert.equal(exchange.remaining_legs,2)
 assert.ok(!('live_response_instance_id' in exchange))
 assert.equal(next.senders[0].unread_count,2)
 assert.equal((await client.deleteChatInboxMessage(id,first.messages[0].message_id)).state,'deleted')
 assert.equal((await client.chatInbox(id)).senders[0].unread_count,1)
 const cancelled=await client.cancelCrossChatHandoff('mail_2')
 assert.equal(cancelled.status,'cancelled')
 assert.ok(!('body' in cancelled))
 assert.equal((await client.chatInbox(id)).senders[0].unread_count,0)
 console.log('PASS Electron handoff details, exchange and unread cancellation')
 console.log('PASS Electron inbox pagination and passive reads')
}
function checkDiscovery(url,token){
 const client=new AgentServerClient(url,token)
 return client
}
app.whenReady().then(()=>exerciseCodex(process.env.QA_AGENTS,process.env.QA_CODEX,check,checkInbox,checkProviders,checkDiscovery)).then(()=>app.exit(0),e=>{console.error(e);app.exit(1)})
