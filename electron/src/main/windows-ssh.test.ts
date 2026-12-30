// @vitest-environment node
// Real SSH transport on loopback. Only the remote installer is simulated:
// never run a Linux installer or access a user's known_hosts in these tests.
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { createHash } from 'node:crypto'
import { mkdtempSync, mkdirSync, writeFileSync, rmSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { Server, utils } from 'ssh2'
import { ServerSetupManager, REMOTE_EXISTING_SERVER_DISCOVERY_SCRIPT, SERVER_SETUP_PREFLIGHT_SCRIPT,
  remoteStageReceiveCommand } from './server-setup'
import { passwordSSH } from './password-ssh'

const fixture = vi.hoisted(() => ({ home: '', port: 0, trust: vi.fn(() => 1) }))
vi.mock('electron', () => ({
  app: { getPath: () => fixture.home, getLocale: () => 'en', getVersion: () => '1.0.12-beta.11' },
  dialog: { showMessageBoxSync: fixture.trust }, net: {}
}))
vi.mock('./logger', () => ({ appLog: vi.fn() }))
vi.mock('ssh2', async importOriginal => {
  const { default: ssh } = await importOriginal<{default: typeof import('ssh2')}>()
  return { Server: ssh.Server, utils: ssh.utils, Client: class extends ssh.Client {
    override connect(config: import('ssh2').ConnectConfig) {
      return super.connect({ ...config, host: '127.0.0.1', port: fixture.port })
    }
  } }
})

const archive = Buffer.from([0x1f, 0x8b, 0, 13, 10, 255, 1])
const staged = '/home/fixture/.cache/agentsdock-setup/agents-server.tar.gz'
const result = 'AGENTSDOCK_SETUP_RESULT=' + JSON.stringify({
  server_url:'http://127.0.0.1:7850', access_token:'x'.repeat(32), service:'existing-ssh'
})
const host = 'fixture@192.0.2.1'
const input = { target:'ssh' as const, sshHost:host, sshPassword:'fixture-only' }
type Reply = { code?:number; out?:string; err?:string }
let answer: (cmd:string, body:Buffer) => Reply
let server: Server
let commands: { cmd:string; body:Buffer }[]
let logins: number
const keys = utils.generateKeyPairSync('ed25519').private
async function start(key:string) {
  server = new Server({ hostKeys:[key] }, client => {
    client.on('error', () => {})
    client.on('authentication', auth => {
      if (auth.method === 'password' && auth.username==='fixture' && auth.password===input.sshPassword) {
        logins++
        auth.accept()
      } else auth.reject(['password'])
    })
    client.on('ready', () => client.on('session', accept => {
      accept().on('exec', (open, _reject, info) => {
        const stream = open()
        const data:Buffer[] = []
        stream.on('data', (chunk:Buffer) => data.push(chunk))
        stream.on('end', () => {
          const body = Buffer.concat(data)
          commands.push({cmd:info.command,body})
          const reply = answer(info.command,body)
          if (reply.err) stream.stderr.write(reply.err)
          if (reply.out) stream.write(reply.out)
          stream.exit(reply.code ?? 0)
          stream.end()
        })
      })
    }))
  })
  await new Promise<void>((resolve,reject) => {
    server.once('error',reject)
    server.listen(0,'127.0.0.1',resolve)
  })
  fixture.port = (server.address() as {port:number}).port
}
function stop() {
  return new Promise<void>(resolve => server.close(() => resolve()))
}
function setup() { return new ServerSetupManager().run(input,vi.fn()) }
describe.runIf(process.platform === 'win32')('Windows password SSH and installer', () => {
  beforeEach(async () => {
    fixture.home = mkdtempSync(join(tmpdir(),'folio ssh 测试-'))
    mkdirSync(join(fixture.home,'folio-server'))
    writeFileSync(join(fixture.home,'folio-server','agents-server.tar.gz'),archive)
    vi.stubGlobal('process', Object.assign(Object.create(process), {resourcesPath:fixture.home}))
    fixture.trust.mockReset().mockReturnValue(1)
    commands=[]
    logins=0
    answer=()=>({out:result})
    await start(keys)
  })
  afterEach(async () => {
    vi.unstubAllGlobals()
    await stop()
    rmSync(fixture.home,{recursive:true,force:true})
  })
  it('confirms the first key once, reuses the trusted host and discovers the existing server', async()=>{
    for(let i=0;i<2;i++) expect((await setup()).serverUrl).toBe('http://192.0.2.1:7850')
    expect(fixture.trust).toHaveBeenCalledTimes(1)
    expect(logins).toBe(2)
    expect(commands).toHaveLength(2)
    expect(commands[0].body.toString()).toBe(REMOTE_EXISTING_SERVER_DISCOVERY_SCRIPT)
    expect(commands[0].cmd).toBe('sh -s -- 7850')
    expect(commands[0].body.toString()).not.toContain(input.sshPassword)
  })
  it('rejects a changed key before password authentication',async()=>{
    await setup()
    await stop()
    await start(utils.generateKeyPairSync('ed25519').private)
    await expect(setup()).rejects.toThrow(/host key changed/)
    expect(logins).toBe(1)
    expect(fixture.trust).toHaveBeenCalledTimes(1)
  })
  it('cancels first contact without sending credentials',async()=>{
    fixture.trust.mockReturnValue(0)
    await expect(setup()).rejects.toThrow(/cancelled/)
    expect(logins).toBe(0)
  })
  it('reports a rejected password and keeps it out of diagnostics',async()=>{
    const manager=new ServerSetupManager()
    await expect(manager.run({...input,sshPassword:'invalid-fixture'},vi.fn())).rejects.toThrow(/username and password/)
    expect(JSON.stringify(manager.diagnostics())).not.toContain('invalid-fixture')
    expect(commands).toHaveLength(0)
  })
  it('transmits LF scripts without changing UTF-8', async()=>{
    answer=(_cmd,data)=>({out:data.toString()})
    const text=await passwordSSH(host,input.sshPassword,new AbortController().signal,exec=>exec('sh -s','测试\r\n'))
    expect(text).toBe('测试\n')
  })
  it('refuses to overwrite an existing but unavailable server',async()=>{
    answer=()=>commands.length===1?{}:{code:79}
    await expect(setup()).rejects.toThrow(/Nothing was overwritten/)
    expect(commands).toHaveLength(2)
  })
  it('surfaces remote prerequisite errors before upload',async()=>{
    answer=()=>commands.length===1?{}:{code:1,err:'AGENTSDOCK_PREFLIGHT_ERROR=Missing prerequisite\n'}
    await expect(setup()).rejects.toThrow('Missing prerequisite')
    expect(commands[1].body.toString()).toContain(SERVER_SETUP_PREFLIGHT_SCRIPT)
  })
  it('stops on an invalid archive acknowledgement',async()=>{
    answer=()=>commands.length===3?{out:'/wrong/path'}:{}
    await expect(setup()).rejects.toThrow(/uploaded installer/)
    expect(commands).toHaveLength(3)
  })
  it('uploads byte-exact archive and pins its digest for remote installation',async()=>{
    answer=()=>commands.length===3?{out:staged+'\r\n'}:commands.length===4?{out:result}:{}
    await setup()
    expect(commands[2].cmd).toBe(remoteStageReceiveCommand('agents-server.tar.gz'))
    expect(commands[2].body.equals(archive)).toBe(true)
    expect(commands[3].cmd).toBe('sh -s -- 7850 false true false')
    expect(commands[3].body.toString()).toContain(createHash('sha256').update(archive).digest('hex'))
  })
  it('rejects an untrusted installer flag before SSH',async()=>{
    await expect(new ServerSetupManager().run({...input,teamHubHost:'true; exit' as unknown as boolean},vi.fn())).rejects.toThrow(/Team Network/)
    expect(logins).toBe(0)
  })
})
