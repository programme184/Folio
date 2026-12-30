import { createHash } from 'node:crypto'
import { existsSync, readFileSync, writeFileSync, mkdirSync } from 'node:fs'
import { join } from 'node:path'
import { app, dialog } from 'electron'
import { Client } from 'ssh2'

type Exec = (command: string, input: string | Buffer) => Promise<string>

export async function passwordSSH<T>(destination: string, password: string, signal: AbortSignal, run: (exec: Exec) => Promise<T>): Promise<T> {
  const match = /^([a-zA-Z0-9._-]+)@([a-zA-Z0-9.:-]+)$/.exec(destination)
  if (!match) throw new Error('Enter username@host.')
  const [, username, host] = match
  const client = new Client()
  const directory = join(app.getPath('userData'), 'ssh-hosts')
  const file = join(directory, createHash('sha256').update(host.toLowerCase()).digest('hex'))
  const zh = app.getLocale().startsWith('zh')
  let reason = ''
  const abort = () => client.destroy()
  signal.throwIfAborted()
  signal.addEventListener('abort', abort, { once: true })
  const timeout = setTimeout(abort, 15 * 60_000)
  try {
    return await new Promise<T>((resolve, reject) => {
      const fail = () => reject(new Error(reason || 'SSH connection closed.'))
      client.on('error', (error: Error & { level?: string }) => {
        if (!reason && error.level === 'client-authentication') reason = zh ? 'SSH 登录失败，请检查用户名和密码。' : 'Check your SSH username and password.'
        fail()
      }).once('close', fail)
      const exec: Exec = (command, input) => new Promise((ok, bad) => {
        if (signal.aborted) return bad(new Error('SSH connection cancelled.'))
        client.exec(command, (error, channel) => {
          if (error) return bad(new Error('SSH command failed.'))
          let output = '', diagnostics = ''
          channel.setEncoding('utf8')
          channel.stderr.setEncoding('utf8')
          channel.on('data', (chunk: string) => { output = (output + chunk).slice(-65536) })
          channel.stderr.on('data', (chunk: string) => { diagnostics = (diagnostics + chunk).slice(-8192) })
          channel.on('error', () => bad(new Error('SSH transfer interrupted.')))
          channel.on('close', (code: number) => {
            if (code === 0) return ok(output)
            if (code === 79) return bad(new Error('Existing server found but unavailable. Start it before reconnecting. Nothing was overwritten.'))
            const message = diagnostics.match(/AGENTSDOCK_PREFLIGHT_ERROR=([^\r\n]+)/)?.[1]
            bad(new Error(message || 'Remote setup failed. Check the SSH account, network and server prerequisites.'))
          })
          // Remote sh requires LF. An uploaded archive must remain byte-exact.
          channel.end(typeof input === 'string' ? input.replace(/\r\n/g, '\n') : input)
        })
      })
      client.once('ready', () => { void run(exec).then(resolve, reject) })
      client.connect({
        host, username, password, readyTimeout: 120000, keepaliveInterval: 15000,
        hostVerifier: (key: Buffer, verify: (trusted: boolean) => void) => {
          try {
            const fingerprint = 'SHA256:' + createHash('sha256').update(key).digest('base64').replace(/=+$/, '')
            if (existsSync(file)) {
              const trusted = readFileSync(file, 'utf8') === fingerprint
              if (!trusted) reason = 'SSH host key changed. Connection refused.'
              verify(trusted)
              return
            }
            const answer = dialog.showMessageBoxSync({
              type: 'question', title: 'Folio · SSH', message: zh ? '首次连接，信任此主机？' : 'Trust this SSH host?',
              detail: destination + '\n\n' + fingerprint + '\n\n' + (zh ? '请核对服务器指纹。' : 'Verify this fingerprint before continuing.'),
              buttons: zh ? ['取消', '是'] : ['Cancel', 'Yes'], defaultId: 0, cancelId: 0
            })
            if (answer !== 1 || signal.aborted) { reason = 'SSH connection cancelled.'; verify(false); return }
            mkdirSync(directory, { recursive: true })
            writeFileSync(file, fingerprint, { flag: 'wx', mode: 0o600 })
            verify(true)
          } catch { reason = 'Could not verify SSH host.'; verify(false) }
        }
      })
    })
  } finally {
    clearTimeout(timeout)
    signal.removeEventListener('abort', abort)
    client.end()
  }
}
