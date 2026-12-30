// Run against an isolated agentsd and the actual Git executable. No user repository.
import { spawn, execFileSync } from 'node:child_process'
import { once } from 'node:events'
import { mkdtempSync, mkdirSync, readFileSync, writeFileSync, unlinkSync } from 'node:fs'
import { rm } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { join, resolve } from 'node:path'
import { randomUUID } from 'node:crypto'
import { createInterface } from 'node:readline'
import { request } from 'node:http'
import assert from 'node:assert/strict'

export async function exerciseGit(binary, makeClient) {
  const root = mkdtempSync(join(tmpdir(), 'folio-git-'))
  const cwd = join(root, '工作区')
  mkdirSync(cwd)
  const env = {...process.env, GIT_CONFIG_GLOBAL:join(root,'empty'), GIT_CONFIG_NOSYSTEM:'1',
    AGENTSDOCK_AGENT_TOKEN:randomUUID(), AGENTSDOCK_WINDOWS_WORKSPACE_PREVIEW:'1'}
  for (const key of Object.keys(env)) {
    if (key.startsWith('GIT_') && !['GIT_CONFIG_GLOBAL','GIT_CONFIG_NOSYSTEM'].includes(key)) delete env[key]
  }
  const git = (...args) => execFileSync('git', args, {cwd, env, windowsHide:true, encoding:'utf8', stdio:['ignore','pipe','pipe']})
  const write = (path, data) => writeFileSync(join(cwd,path), data)
  const args = ['serve','--bind','127.0.0.1','--port','0','--state-dir',join(root,'state')]
  const child = spawn(resolve(binary),args,{env,windowsHide:true,stdio:['ignore','pipe','inherit']})
  try {
    const [line] = await once(createInterface({input:child.stdout}),'line')
    const base = 'http://' + JSON.parse(line).address
    const call = (path,body,expected=200) => new Promise((accept,reject)=>{
      const req=request(base+'/api/'+path,{method:body?'POST':'GET',signal:AbortSignal.timeout(40000),
        headers:{'X-AgentsDock-Token':env.AGENTSDOCK_AGENT_TOKEN,'Content-Type':'application/json'}},res=>{
        let data=''
        res.setEncoding('utf8')
        res.on('data',chunk=>{data+=chunk})
        res.on('end',()=>{
          try{
            assert.equal(res.statusCode,expected,path+' '+data.slice(0,300))
            accept(JSON.parse(data))
          }catch(e){reject(e)}
        })
      })
      req.on('error',reject)
      req.end(JSON.stringify(body))
    })
    const id=(await call('sessions',{cwd,backend:'codex'})).session.id
    const client=makeClient?.(base,env.AGENTSDOCK_AGENT_TOKEN)
    const url='sessions/'+id+'/workspace/git'
    const status=()=>client?client.workspaceGitStatus(id):call(url)
    const diff=(name,view)=>client?client.workspaceGitDiff(id,name,view):call(url+'/diff?'+new URLSearchParams({path:name,view}))
    const act=async(action,extra={},expected=200)=>{
      const body={action,expected_revision:(await status()).revision,...extra}
      return client&&expected===200?client.workspaceGitAction(id,body):call(url+'/action',body,expected)
    }
    await call(url,undefined,422)
    git('init','-b','main')
    git('config','user.name','Folio Test')
    git('config','user.email','folio@example.invalid')
    git('config','core.autocrlf','false')
    const name='测试 [1].txt'
    write(name,'base\n')
    write('other','left alone\n')
    assert.equal((await status()).head,null)
    assert.match((await diff(name,'unstaged')).diff,/\+base/)
    const stale=(await status()).revision
    write(name,'changed\n')
    assert.equal((await act('stage',{paths:[name],expected_revision:stale},409)).detail.code,'git_stale_revision')
    write(name,'base\n')
    write('.git/index.lock','busy')
    assert.equal((await act('stage',{paths:[name]},409)).detail.code,'git_index_locked')
    unlinkSync(join(cwd,'.git/index.lock'))
    assert.equal((await act('stage',{paths:[name]})).staged_count,1)
    assert.match((await diff(name,'staged')).diff,/\+base/)
    assert.equal((await act('unstage',{paths:[name]})).staged_count,0)
    await act('stage',{paths:[name]})
    mkdirSync(join(cwd,'.git/hooks'),{recursive:true})
    writeFileSync(join(cwd,'.git/hooks/pre-commit'),'#!/bin/sh\nexit 1\n',{mode:0o755})
    assert.equal((await act('commit',{message:'blocked'},409)).detail.code,'git_hooks_require_terminal')
    unlinkSync(join(cwd,'.git/hooks/pre-commit'))
    await act('commit',{message:'initial'})
    assert.equal(git('ls-files','-z'),name+'\0')
    await call(url+'/diff?path=../escape&view=staged',undefined,400)
    write('.gitattributes','other filter=custom\n')
    assert.equal((await act('stage',{paths:['other']},409)).detail.code,'git_custom_driver')
    unlinkSync(join(cwd,'.gitattributes'))
    git('switch','-c','side')
    write(name,'theirs\n')
    git('commit','-am','side')
    git('switch','main')
    write(name,'ours\n')
    git('commit','-am','main')
    assert.throws(()=>git('merge','side'))
    assert.equal((await status()).conflict_count,1)
    await act('abort',{},400)
    assert.equal((await act('abort',{confirmed:true})).operation,null)
    assert.equal(readFileSync(join(cwd,name),'utf8'),'ours\n')
    assert.throws(()=>git('merge','side'))
    const conflict=client?await client.workspaceGitConflict(id,name):await call(url+'/conflict?path='+encodeURIComponent(name))
    assert.deepEqual([conflict.base,conflict.ours,conflict.theirs],['base\n','ours\n','theirs\n'])
    await act('resolve',{path:name,content:conflict.result},409)
    assert.equal((await act('resolve',{path:name,content:'resolved\n'})).conflict_count,0)
    assert.equal((await act('continue')).operation,null)
    assert.equal(git('show','HEAD:'+name),'resolved\n')
    assert.equal(git('status','--porcelain').trim(),'?? other')
    git('mv',name,'renamed')
    const rename=(await status()).files.find(f=>f.path==='renamed')
    assert.equal(rename.original_path,name)
    assert.equal((await act('unstage',{paths:['renamed']})).staged_count,0)
    unlinkSync(join(cwd,'renamed'))
    git('restore','--',name)
    write('one','initial\n')
    write('two','initial\n')
    git('add','one','two')
    git('commit','-m','base')
    git('switch','-c','feature')
    for(const file of ['one','two']){
      write(file,'feature\n')
      git('commit','-am',file)
    }
    git('switch','main')
    for(const file of ['one','two'])write(file,'main\n')
    git('commit','-am','main changes')
    git('switch','feature')
    assert.throws(()=>git('rebase','main'))
    assert.equal((await status()).operation,'rebase')
    await act('resolve',{path:'one',content:'resolved one\n'})
    const next=await act('continue')
    assert.ok(next.files.some(f=>f.path==='two' && f.conflicted))
    assert.match(git('ls-files','--unmerged'),/two/)
    await act('resolve',{path:'two',content:'resolved two\n'})
    assert.equal((await act('continue')).operation,null)
    assert.equal(git('show','HEAD:one'),'resolved one\n')
    assert.equal(git('show','HEAD:two'),'resolved two\n')
    console.log('PASS rename, rebase with consecutive conflicts')
    console.log('PASS status, staged and unstaged diffs, index lock, stale edits, literal paths, partial commit, hooks, filters, conflict, abort, resolve and continue')
  } finally {
    if(child.exitCode===null&&child.signalCode===null){
      const exited=once(child,'exit')
      child.kill()
      await exited
    }
    await rm(root,{recursive:true,force:true,maxRetries:8})
  }
}
if(!process.versions.electron) exerciseGit(process.argv[2]).catch(e=>{console.error(e);process.exitCode=1})
