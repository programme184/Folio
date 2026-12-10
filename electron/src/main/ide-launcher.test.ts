import { describe, expect, it } from 'vitest'
import { mkdtemp, readFile, stat } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { ideLaunchArguments, ideLinuxSandboxArgs, prepareIdeProfile } from './ide-launcher'

describe('Code OSS launcher', () => {
  it('passes project and profile paths as separate arguments', () => {
    expect(ideLaunchArguments('/profile data', '/extension data', '/project with spaces')).toEqual([
      '--new-window', '--user-data-dir', '/profile data', '--extensions-dir', '/extension data', '/project with spaces'
    ])
  })

  it('uses the Linux no-sandbox switch only when neither sandbox path works', () => {
    const args = ['--new-window', '/project']
    expect(ideLinuxSandboxArgs(args, 'linux', false, false)).toEqual(['--no-sandbox', ...args])
    expect(ideLinuxSandboxArgs(args, 'linux', true, false)).toEqual(args)
    expect(ideLinuxSandboxArgs(args, 'linux', false, true)).toEqual(args)
    expect(ideLinuxSandboxArgs(args, 'darwin', false, false)).toEqual(args)
  })

  it('installs One Dark Pro and settings for a local-folder IDE without adding a disconnected Folio chat view', async () => {
    const root = await mkdtemp(join(tmpdir(), 'folio-local-theme-'))
    const extensions = join(root, 'extensions')
    const userData = join(root, 'user-data')
    await prepareIdeProfile(join(process.cwd(), 'ide-extension'), extensions, userData, false)
    const settings = JSON.parse(await readFile(join(userData, 'User', 'settings.json'), 'utf8'))
    expect(settings['workbench.colorTheme']).toBe('One Dark Pro')
    expect(settings['workbench.secondarySideBar.defaultVisibility']).toBe('hidden')
    expect((await stat(join(extensions, 'zhuangtongfa.material-theme-3.20.7', 'LICENSE.txt'))).isFile()).toBe(true)
    await expect(stat(join(extensions, 'folio.folio-agent-0.1.0'))).rejects.toMatchObject({ code: 'ENOENT' })
  })
})
