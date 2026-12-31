import { DatabaseSync } from 'node:sqlite'
import { app, dialog } from 'electron'
import childProcess from 'node:child_process'
import { cp, mkdir, readdir, readFile, stat, writeFile } from 'node:fs/promises'
import { dirname, join } from 'node:path'
import { existsSync } from 'node:fs'
import { AppService } from './service'
import type { Session } from '../shared/types'
import { startIdeBridge, type IdeBridgeHandle } from './ide-bridge-server'
import {
  chromeSandboxHelperReady,
  folioLinuxDesktopCommand,
  installFolioLinuxIcon,
  folioDesktopNeedsNoSandbox,
  readSysctl,
  unprivilegedNamespacesFromSysctl
} from './folio-linux-identity'

export function ideWorkspaceUri(path: string): string {
  const normalized = path.replace(/\\/g, '/').replace(/^([a-z]):\//i, (_, drive: string) => '/' + drive.toUpperCase() + ':/')
  return 'folio-remote:' + encodeURI(normalized).replace(/#/g, '%23').replace(/\?/g, '%3F')
}

/** The IDE process keeps its own profile; it never receives Folio credentials. */
export function ideLaunchArguments(userData: string, extensions: string, folder: string): string[] {
  return ['--new-window', '--disable-workspace-trust', '--user-data-dir', userData, '--extensions-dir', extensions, folder]
}

export function ideLinuxSandboxArgs(args: string[], platform: NodeJS.Platform, helperReady: boolean, namespaces: boolean): string[] {
  return platform === 'linux' && folioDesktopNeedsNoSandbox(helperReady, namespaces) ? ['--no-sandbox', ...args] : args
}

async function resolveIdeExecutable(): Promise<string | null> {
  const binary = process.platform === 'win32' ? 'Code - OSS.exe' : 'code-oss'
  const bundled = process.platform === 'win32' && app.isPackaged
    ? join(process.resourcesPath, 'Folio-IDE-Code-OSS', 'VSCodium.exe') : null
  if (bundled && !process.env.FOLIO_IDE_EXECUTABLE) {
    if (!existsSync(bundled)) throw new Error('Folio IDE is missing. Reinstall Folio to restore the bundled editor.')
    return bundled
  }
  const localBuild = [
    ...[0, 1, 2, 3].map(depth => join(app.getAppPath(), ...Array(depth).fill('..'), 'dist', 'Folio-IDE-Code-OSS', binary)),
    join(dirname(process.execPath), 'Folio-IDE-Code-OSS', binary)
  ].find(existsSync)
  const selected = process.env.FOLIO_IDE_EXECUTABLE || localBuild || (await dialog.showOpenDialog({
    title: 'Select Code OSS executable', properties: process.platform === 'darwin' ? ['openFile', 'openDirectory'] : ['openFile']
  })).filePaths[0]
  if (!selected) return null
  let executable = selected
  if (process.platform === 'darwin' && selected.endsWith('.app')) {
    const macos = join(selected, 'Contents', 'MacOS')
    const entries = await readdir(macos)
    if (entries.length !== 1) throw new Error('The selected IDE app has no unambiguous executable.')
    executable = join(macos, entries[0])
  }
  const file = await stat(executable)
  if (!file.isFile()) throw new Error('The selected IDE executable is not a file.')
  return executable
}

function bundledExtensionSource(): string {
  const source = [
    join(process.resourcesPath, 'folio-ide-extension'),
    ...[0, 1, 2, 3].map(depth => join(app.getAppPath(), ...Array(depth).fill('..'), 'ide-extension'))
  ].find(path => existsSync(join(path, 'package.json')))
  if (!source) throw new Error('The Folio IDE extension is missing from this desktop build.')
  return source
}

// The native window is painted before the workbench reads settings.json.
// Seed just its color keys. Never share workspace history or window layout.
export async function ideStartupColors(extensionSource: string, name: string) {
  const folder = join(extensionSource, 'live-markdown')
  const manifest = JSON.parse(await readFile(join(folder, 'package.json'), 'utf8'))
  const theme = manifest.contributes.themes.find((item: { label: string }) => item.label === name)
  if (theme) {
    const data = JSON.parse(await readFile(join(folder, theme.path), 'utf8'))
    return { theme: theme.uiTheme, themeBackground: data.colors['editor.background'] }
  }
  if (name === 'High Contrast') return { theme: 'hc-black', themeBackground: '#000000' }
  if (name === 'Light High Contrast') return { theme: 'hc-light', themeBackground: '#ffffff' }
  if (name === 'Quiet Light') return { theme: 'vs', themeBackground: '#f5f5f5' }
  if (/light/i.test(name)) return { theme: 'vs', themeBackground: '#ffffff' }
  return { theme: 'vs-dark', themeBackground: name === 'One Dark Pro' ? '#282c34' : '#1f1f1f' }
}

export async function prepareIdeProfile(extensionSource: string, extensions: string, userData: string, withAgent: boolean, preference = join(dirname(userData), 'color-theme')): Promise<void> {
  const themeSource = join(extensionSource, 'vendor', 'one-dark-pro')
  if (!existsSync(join(themeSource, 'package.json')) || !existsSync(join(themeSource, 'LICENSE.txt'))) {
    throw new Error('The One Dark Pro theme is missing from this desktop build.')
  }
  await mkdir(extensions, { recursive: true })
  await cp(themeSource, join(extensions, 'zhuangtongfa.material-theme-3.20.7'), { recursive: true, force: true })
  await cp(join(extensionSource, 'live-markdown'), join(extensions, 'folio.live-markdown-1.0.0'), { recursive: true, force: true })
  if (withAgent) await cp(extensionSource, join(extensions, 'folio.folio-agent-0.1.0'), { recursive: true, force: true })
  const userSettings = join(userData, 'User', 'settings.json')
  if (!existsSync(userSettings)) {
    const theme = (await readFile(preference, 'utf8').catch(() => '')).trim()
    const name = theme && theme.length <= 256 ? theme : 'One Dark Pro'
    const storage = join(userData, 'User', 'globalStorage')
    await mkdir(storage, { recursive: true })
    const colors = await ideStartupColors(extensionSource, name)
    const background = colors.themeBackground
    const foreground = ['vs', 'hc-light'].includes(colors.theme) ? '#333333' : '#cccccc'
    const windowSplash = { baseTheme: colors.theme, colorInfo: { background, editorBackground: background, foreground } }
    // Code OSS reads the workbench cache separately from the native splash.
    // Seed only fresh profiles. Installed extensions supply the full palette.
    const database = join(storage, 'state.vscdb')
    if (!existsSync(database)) {
      const db = new DatabaseSync(database)
      try {
        db.exec('CREATE TABLE IF NOT EXISTS ItemTable (key TEXT UNIQUE ON CONFLICT REPLACE, value BLOB)')
        db.prepare('INSERT OR IGNORE INTO ItemTable (key, value) VALUES (?, ?)').run('colorThemeData', JSON.stringify({
          id: colors.theme, label: name, settingsId: name,
          colorMap: { 'editor.background': background, foreground }
        }))
      } finally { db.close() }
    }
    await writeFile(join(storage, 'storage.json'), JSON.stringify({ ...colors, windowSplash }), { flag: 'wx', mode: 0o600 })
      .catch(error => { if (error.code !== 'EEXIST') throw error })
    await writeFile(userSettings, JSON.stringify({
      'chat.disableAIFeatures': true,
      'workbench.startupEditor': 'none',
      'workbench.colorTheme': name,
      'window.systemColorTheme': 'auto',
      'workbench.secondarySideBar.defaultVisibility': withAgent ? 'visible' : 'hidden'
    }, null, 2), { flag: 'wx', mode: 0o600 }).catch(error => { if ((error as NodeJS.ErrnoException).code !== 'EEXIST') throw error })
  }
}

async function launchIde(executable: string, args: string[], root: string, extraEnv: Record<string, string> = {}): Promise<void> {
  const sourceRoot = dirname(dirname(dirname(executable)))
  const developmentBuild = dirname(executable).endsWith(join('.build', 'electron'))
    && existsSync(join(sourceRoot, 'package.json'))
  const environment: NodeJS.ProcessEnv = { ...process.env, FOLIO_IDE_THEME_FILE: join(app.getPath('userData'), 'code-oss', 'color-theme') }
  const launchArgs = ideLinuxSandboxArgs(
    args,
    process.platform,
    chromeSandboxHelperReady(executable),
    unprivilegedNamespacesFromSysctl(
      readSysctl('/proc/sys/kernel/apparmor_restrict_unprivileged_userns'),
      readSysctl('/proc/sys/kernel/unprivileged_userns_clone')
    )
  )
  for (const key of Object.keys(environment)) {
    if (/^(AGENTSDOCK_|ZENITHDOCK_|ZENITHBOT_)/.test(key) || /TOKEN|API_KEY|SECRET|PASSWORD|CREDENTIAL/i.test(key)) delete environment[key]
  }
  if (process.platform === 'linux') {
    const iconSource = join(bundledExtensionSource(), 'folio-ide-icon.png')
    if (existsSync(iconSource)) {
      // The unpacked Code OSS build uses this WM_CLASS but ships no desktop entry.
      const applications = join(app.getPath('home'), '.local', 'share', 'applications')
      const entry = join(applications, 'folio-ide.desktop')
      const command = folioLinuxDesktopCommand({ packaged: true, execPath: executable, appPath: '', noSandbox: launchArgs.includes('--no-sandbox') })
      try {
        await mkdir(applications, { recursive: true })
        const existing = await readFile(entry, 'utf8').catch(error => {
          if ((error as NodeJS.ErrnoException).code === 'ENOENT') return null
          throw error
        })
        if (existing === null || /^Name=Folio IDE$/m.test(existing)) {
          const icon = installFolioLinuxIcon(iconSource, app.getPath('home'), 'folio-ide')
          await writeFile(entry, `[Desktop Entry]
Type=Application
Name=Folio IDE
Exec=${command}
Icon=${icon}
StartupWMClass=code-oss
NoDisplay=true
`, { flag: existing === null ? 'wx' : 'w' })
        }
      } catch (error) {
        if ((error as NodeJS.ErrnoException).code !== 'EEXIST') console.warn('Could not register the Folio IDE dock icon', error)
      }
    }
  }
  await new Promise<void>((resolve, reject) => {
    const child = childProcess.spawn(executable, developmentBuild ? [sourceRoot, ...launchArgs] : launchArgs, {
      cwd: developmentBuild ? sourceRoot : undefined,
      env: developmentBuild ? { ...environment, ...extraEnv, NODE_ENV: 'development', VSCODE_DEV: '1', VSCODE_CLI: '1', VSCODE_PORTABLE: root } : { ...environment, ...extraEnv },
      detached: true, stdio: 'ignore'
    })
    const started = setTimeout(() => { child.unref(); resolve() }, 1500)
    child.once('error', error => { clearTimeout(started); reject(error) })
    child.once('exit', (code, signal) => {
      clearTimeout(started)
      if (code === 0) resolve()
      else reject(new Error(`The IDE exited before opening (${signal ? `signal ${signal}` : `code ${code ?? 'unknown'}`}).`))
    })
  })
}

export async function openLocalIdeFolder(): Promise<boolean> {
  const executable = await resolveIdeExecutable()
  if (!executable) return false

  const folder = (await dialog.showOpenDialog({ title: 'Open local folder in IDE', properties: ['openDirectory'] })).filePaths[0]
  if (!folder) return false
  const directory = await stat(folder)
  if (!directory.isDirectory()) throw new Error('The selected IDE folder is not a directory.')

  const root = join(app.getPath('userData'), 'code-oss')
  const userData = join(root, 'user-data')
  const extensions = join(root, 'extensions')
  await prepareIdeProfile(bundledExtensionSource(), extensions, userData, false)
  const args = ideLaunchArguments(userData, extensions, folder)
  await launchIde(executable, args, root)
  return true
}

interface OpenIde {
  bridge: IdeBridgeHandle
  profileIsCurrent(): boolean
}

const openIdes = new Map<string, OpenIde>()
const openingIdes = new Map<string, Promise<boolean>>()

export function openSessionIde(service: AppService, sessionId: string): Promise<boolean> {
  const scope = service.teamHubServerScope()
  const key = JSON.stringify([scope.profileId, sessionId])
  const launchKey = JSON.stringify([key, scope.profileGeneration])
  const pending = openingIdes.get(launchKey)
  if (pending) return pending
  const launch = openScopedSessionIde(service, sessionId, scope, key)
    .finally(() => openingIdes.delete(launchKey))
  openingIdes.set(launchKey, launch)
  return launch
}

async function openScopedSessionIde(
  service: AppService, sessionId: string, scope: ReturnType<AppService['teamHubServerScope']>, key: string
): Promise<boolean> {
  const assertSelectedProfile = (): void => {
    if (!service.matchesProfileScope(scope.profileId, scope.profileGeneration)) {
      throw new Error('The selected server changed. Open the IDE from the current chat again.')
    }
  }
  const session = (await service.listSessions()).find(item => item.id === sessionId)
  if (!session) throw new Error('This chat is no longer on the selected server.')
  if (!session.cwd) throw new Error('Choose a project directory for this chat before opening the IDE.')
  const executable = await resolveIdeExecutable()
  if (!executable) return false
  assertSelectedProfile()

  const existing = openIdes.get(key)
  if (existing?.bridge.isCurrent() && existing.profileIsCurrent()
    && existing.bridge.matchesWorkspace(session)) {
    await launchSessionWorkspace(executable, session, existing.bridge, true, assertSelectedProfile)
    return true
  }
  existing?.bridge.close()

  // A project keeps its own server client when the desktop selects another.
  const ideService = new AppService({
    settings: service.settings, cache: service.cache, initialProfileId: scope.profileId,
    embeddedPane: true, localServerDiscovery: async () => []
  })
  let bridge: IdeBridgeHandle | undefined
  let stopWatching: (() => void) | undefined
  try {
    ideService.start()
    const initial = await ideService.bootstrap()
    await ideService.refreshServer(scope.profileId, initial.profileGeneration)
    assertSelectedProfile()
    const revision = service.settings.connectionRevision(scope.profileId)
    const identity = service.settings.getProfile(scope.profileId)?.serverIdentity
    const profileIsCurrent = (): boolean => {
      const profile = service.settings.getProfile(scope.profileId)
      return !!profile && profile.serverIdentity === identity && service.settings.connectionRevision(scope.profileId) === revision
    }
    bridge = await startIdeBridge(ideService, session, () => {
      if (openIdes.get(key)?.bridge === bridge) openIdes.delete(key)
      stopWatching?.()
      ideService.stop()
    })
    const openedBridge = bridge
    stopWatching = service.observeIdeEvents(name => {
      if (name === 'server:profiles' && !profileIsCurrent()) openedBridge.close()
    })
    assertSelectedProfile()
    if (!bridge.isCurrent() || !profileIsCurrent()) throw new Error('The server connection changed. Open the IDE again.')
    openIdes.set(key, { bridge, profileIsCurrent })
    await launchSessionWorkspace(executable, session, bridge, false, () => {
      assertSelectedProfile()
      if (!openedBridge.isCurrent()) throw new Error('The server connection changed. Open the IDE again.')
    })
    return true
  } catch (error) {
    if (bridge) bridge.close()
    else ideService.stop()
    throw error
  }
}

async function launchSessionWorkspace(
  executable: string, session: Session, bridge: IdeBridgeHandle, reused: boolean, beforeLaunch: () => void
): Promise<void> {
  const root = join(app.getPath('userData'), 'code-oss', bridge.profileId, session.id, bridge.instanceId)
  const extensions = join(root, 'extensions')
  const userData = join(root, 'user-data')
  const workspace = join(root, 'project.code-workspace')
  if (!reused) {
    await prepareIdeProfile(bundledExtensionSource(), extensions, userData, true, join(app.getPath('userData'), 'code-oss', 'color-theme'))
    await writeFile(workspace, JSON.stringify({ folders: bridge.directories.map(path => ({ uri: ideWorkspaceUri(path) })) }), { mode: 0o600 })
  }
  const args = [reused ? '--reuse-window' : '--new-window', '--disable-workspace-trust', '--skip-welcome', '--user-data-dir', userData, '--extensions-dir', extensions, workspace]
  const testDebugPort = Number(process.env.FOLIO_IDE_TEST_CDP_PORT)
  if (Number.isSafeInteger(testDebugPort) && testDebugPort >= 1024 && testDebugPort <= 65535) {
    args.unshift('--remote-debugging-address=127.0.0.1', `--remote-debugging-port=${testDebugPort}`)
  }
  beforeLaunch()
  await launchIde(executable, args, root, {
    FOLIO_IDE_BRIDGE_ADDRESS: bridge.address,
    FOLIO_IDE_BRIDGE_SECRET: bridge.secret
  })
}
