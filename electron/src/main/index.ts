import { startWindowsServer } from './windows-local'
import { app, BrowserWindow, clipboard, dialog, Menu, nativeImage, powerMonitor, protocol, session, shell, type MenuItemConstructorOptions, type WebContents } from 'electron'
import { join } from 'node:path'
import { writeFile } from 'node:fs/promises'
import { existsSync, mkdirSync, readFileSync, writeFileSync } from 'node:fs'
import { registerIpc, registerTrustedEmbeddedRenderer } from './ipc'
import { appLog } from './logger'
import { reportStorageError } from './storage-health'
import { AppService } from './service'
import { createEditMenu } from './edit-menu'
import { openLocalIdeFolder } from './ide-launcher'
import { LanguageSettings } from './language'
import { localizeNativeMenu } from './native-menu'
import { t } from '../shared/i18n'
import type { ServerSetupManager } from './server-setup'
import { AppUpdateManager } from './updater'
import { CoordinatedUpdateManager, fileCoordinatedUpdateStore, type SignedServerRelease } from './coordinated-updates'
import { installWindowCloseFlush } from './window-close'
import { parseMediaURL } from '../shared/media-url'
import { shortcutAccelerator } from '../shared/shortcuts'
import { workspacePathFromInternalLink } from '../shared/workspace-link-url'
import { LazyTeamHubService } from './team-hub-lazy-service'
import { TeamHubService } from './team-hub-service'
import { resolveUserDataPath } from './user-data-path'
import { configurePortableStorage } from './portable-storage'
import { platformWindowChrome } from './window-chrome'
import {
  SECURE_PEER_INVITE_EVENT,
  installSecurePeerDeepLinkLifecycle,
  SecurePeerDeepLinkRouter
} from './secure-peer-deep-link'
import {
  chromeSandboxHelperReady,
  configureLinuxPasswordStore,
  folioDesktopNeedsNoSandbox,
  folioLinuxDesktopCommand,
  folioLinuxDesktopEntry,
  folioLinuxNeedsLaunchShim,
  installElectronLaunchShim,
  installFolioLinuxIcon,
  readSysctl,
  shouldInstallFolioLinuxDesktopEntry,
  unprivilegedNamespacesFromSysctl
} from './folio-linux-identity'
import { permissionAllowed } from './session-permissions'
import { CanvasPreviewStore } from './canvas-preview'
import { createRendererLoadRecovery } from './renderer-load-recovery'

configureLinuxPasswordStore(process.platform, app.commandLine, process.env.XDG_CURRENT_DESKTOP)

protocol.registerSchemesAsPrivileged([
  { scheme: 'agentsdock-media', privileges: { standard: true, secure: true, stream: true } },
  { scheme: 'agentsdock-canvas', privileges: { standard: true, secure: true, bypassCSP: true, supportFetchAPI: true, corsEnabled: true, codeCache: true } }
])

// Keep the preview app's cache, drafts, and encrypted settings when the
// production bundle replaces it as the canonical AgentsDock binary.
const userDataPath = resolveUserDataPath(
  app.getPath('appData'),
  process.resourcesPath,
  app.isPackaged,
  process.env.AGENTSDOCK_USER_DATA
)
const portableStorage = configurePortableStorage(app, process.resourcesPath, userDataPath)
if (!portableStorage) app.setPath('userData', userDataPath)
process.on('uncaughtException', error => { reportStorageError(error); appLog('fatal', 'uncaught exception', errorDetails(error)) })
process.on('unhandledRejection', reason => { reportStorageError(reason); appLog('fatal', 'unhandled rejection', errorDetails(reason)) })
if (!app.requestSingleInstanceLock()) {
  app.quit()
} else {
  installFolioLinuxIdentity(folioWindowIconPath())
  let mainWindow: BrowserWindow | null = null
  let service: AppService | null = null
  let serverSetup: ServerSetupManager | null = null
  let teamHub: LazyTeamHubService | null = null
  let language: LanguageSettings | null = null
  let coordinatedUpdates: CoordinatedUpdateManager | null = null
  const embeddedPaneServices = new Map<number, EmbeddedPaneRuntime>()
  const appWindows = new Set<BrowserWindow>()
  const securePeerDeepLinks = new SecurePeerDeepLinkRouter()
  let deepLinkWindow: BrowserWindow | null = null
  let openAdditionalWindow: (() => BrowserWindow) | null = null
  let pendingNewWindows = 0
  const focusedAppWindow = (): BrowserWindow | null => {
    const focused = BrowserWindow.getFocusedWindow()
    if (focused && appWindows.has(focused) && !focused.isDestroyed()) return focused
    if (mainWindow && appWindows.has(mainWindow) && !mainWindow.isDestroyed()) return mainWindow
    return [...appWindows].find(window => !window.isDestroyed()) ?? null
  }
  const isAppWebContents = (webContents: WebContents | null): boolean => (
    [...appWindows].some(window => !window.isDestroyed() && window.webContents === webContents)
  )
  const revealWindow = (window: BrowserWindow | null): void => {
    if (!window || window.isDestroyed()) return
    if (window.isMinimized()) window.restore()
    window.show()
    window.focus()
  }
  const showMainWindow = (): void => {
    const invited = deepLinkWindow && !deepLinkWindow.isDestroyed() ? deepLinkWindow : null
    revealWindow(invited ?? focusedAppWindow())
  }
  const deliverSecurePeerInvite = (payload: { invite: string }): boolean => {
    const target = deepLinkWindow && !deepLinkWindow.isDestroyed() ? deepLinkWindow : focusedAppWindow()
    if (!target || target.isDestroyed() || target.webContents.isDestroyed() || target.webContents.isLoadingMainFrame()) return false
    target.webContents.send(SECURE_PEER_INVITE_EVENT, payload)
    revealWindow(target)
    return true
  }
  const acceptSecurePeerInvites = (window: BrowserWindow): boolean => {
    if (window.isDestroyed() || window.webContents.isDestroyed() || window.webContents.isLoadingMainFrame()) return false
    securePeerDeepLinks.rendererReady(deliverSecurePeerInvite)
    return true
  }
  const bindDeepLinks = (window: BrowserWindow): void => {
    if (deepLinkWindow && !deepLinkWindow.isDestroyed()) return
    deepLinkWindow = window
    securePeerDeepLinks.rendererUnavailable()
    window.webContents.on('did-start-loading', () => {
      if (deepLinkWindow === window) securePeerDeepLinks.rendererUnavailable()
    })
    window.on('closed', () => {
      if (deepLinkWindow !== window) return
      deepLinkWindow = null
      securePeerDeepLinks.rendererUnavailable()
      const next = [...appWindows].find(candidate => candidate !== window && !candidate.isDestroyed())
      if (!next) return
      bindDeepLinks(next)
      acceptSecurePeerInvites(next)
    })
  }
  const attachAppWindow = (window: BrowserWindow): void => {
    appWindows.add(window)
    window.on('focus', () => { mainWindow = window })
    window.on('closed', () => {
      appWindows.delete(window)
      if (mainWindow === window) mainWindow = focusedAppWindow()
    })
    mainWindow = window
    if (service) installEmbeddedPaneHost(window, service, embeddedPaneServices)
    bindDeepLinks(window)
    service?.addWindow(window)
  }
  const openAppWindow = (): BrowserWindow => {
    const window = createWindow(appWindows.size * 28)
    attachAppWindow(window)
    return window
  }
  const requestNewWindow = (): void => {
    if (openAdditionalWindow) openAdditionalWindow()
    else pendingNewWindows += 1
  }
  const protocolRegistered = installSecurePeerDeepLinkLifecycle({
    packaged: app.isPackaged,
    platform: process.platform,
    defaultApp: process.defaultApp,
    execPath: process.execPath,
    argv: process.argv,
    router: securePeerDeepLinks,
    showMainWindow,
    openNewWindow: requestNewWindow,
    registerOpenURL: listener => { app.on('open-url', listener) },
    registerSecondInstance: listener => { app.on('second-instance', (_event, commandLine) => listener(commandLine)) },
    setDefaultProtocolClient: (scheme, executable, args) => executable
      ? app.setAsDefaultProtocolClient(scheme, executable, args)
      : app.setAsDefaultProtocolClient(scheme)
  })
  if (protocolRegistered === false) appLog('main', 'could not register secure peer invite protocol')
  // Keep the service alive until Electron's ordinary quit lifecycle closes
  // the renderer. The native close handshake persists the last draft and
  // timeline position using the current profile generation; will-quit stops
  // the service only after that handshake has completed.
  const updater = new AppUpdateManager(status => {
    for (const window of BrowserWindow.getAllWindows()) {
      if (!window.isDestroyed()) window.webContents.send('app:update', status)
    }
  }, {
    prepareInstall: async (release, version) => {
      if (!coordinatedUpdates) throw new Error('Server update coordination is not ready.')
      await coordinatedUpdates.prepareForInstall(release, version)
    },
    retryServers: async profileId => { await coordinatedUpdates?.retry(profileId) }
  })

  app.whenReady().then(async () => {
    try {
      const canvasPreviews = new CanvasPreviewStore()
      language = new LanguageSettings(app.getPath('userData'), () => app.getPreferredSystemLanguages()[0] || app.getLocale(), snapshot => {
        createMenu(() => focusedAppWindow())
        for (const window of BrowserWindow.getAllWindows()) {
          if (!window.isDestroyed()) window.webContents.send('app:language', snapshot)
        }
      })
      appLog('main', 'application ready', { version: app.getVersion(), electron: process.versions.electron })
      if (portableStorage) {
        appLog('storage', 'portable directories configured', Object.fromEntries(
          (['userData', 'sessionData', 'temp', 'logs', 'crashDumps', 'downloads'] as const)
            .map(name => [name, app.getPath(name)])
        ))
      }
      appLog('main', 'constructing app service')
      service = new AppService({
        onServerReachable: (profileId, health) => coordinatedUpdates?.serverReachable(profileId, health),
        onServerUnavailable: profileId => coordinatedUpdates?.serverUnavailable(profileId),
        removeTeamHubProfile: profileId => {
          const currentTeamHub = teamHub
          if (!currentTeamHub) throw new Error('Teamspace profile cleanup is not available yet.')
          return currentTeamHub.removeServerProfile(profileId)
        }
      })
      const appService = service
      if (process.platform === 'win32' && app.isPackaged) {
        app.setAppUserModelId('io.github.programme184.Folio')
        await startWindowsServer(appService.settings).catch(error => appLog('local-server', 'Launch failed', errorDetails(error)))
      }
      coordinatedUpdates = new CoordinatedUpdateManager({
        profiles: () => appService.coordinatedUpdateProfiles(),
        connect: profile => appService.coordinatedUpdateConnection(profile),
        store: fileCoordinatedUpdateStore(join(app.getPath('userData'), 'coordinated-updates.json')),
        onError: error => updater.setServerUpdateError(errorDetails(error).message),
        publish: records => updater.setServerUpdates(records)
      })
      teamHub = new LazyTeamHubService(() => new TeamHubService({
        discovery: {
          currentScope: () => appService.teamHubServerScope(),
          currentMailHintScope: expected => appService.currentMailHintScope(expected),
          currentDiscovery: expected => appService.currentTeamHubDiscovery(expected),
          discover: expected => appService.discoverTeamHub(expected),
          configureTeamHubServerRole: (expected, input) => appService.configureTeamHubServerRole(expected, input),
          requestBootstrapProof: (expected, input) => appService.requestTeamHubBootstrapProof(expected, input),
          securePeerStatus: expected => appService.securePeerStatus(expected),
          securePeerHostPeers: (expected, teamId) => appService.securePeerHostPeers(expected, teamId),
          revokeSecurePeerHostPeer: (expected, teamId, input) => appService.revokeSecurePeerHostPeer(expected, teamId, input),
          configureSecurePeerHost: (expected, input) => appService.configureSecurePeerHost(expected, input),
          requestSecurePeerPairing: (expected, input) => appService.requestSecurePeerPairing(expected, input),
          waitForSecurePeerPairingCompletion: (expected, input, signal) => appService.waitForSecurePeerPairingCompletion(expected, input, signal),
          refreshSecurePeerPairing: (expected, pairingId) => appService.refreshSecurePeerPairing(expected, pairingId),
          cancelSecurePeerPairing: (expected, pairingId) => appService.cancelSecurePeerPairing(expected, pairingId),
          approveSecurePeerPairing: (expected, input) => appService.approveSecurePeerPairing(expected, input),
          rejectSecurePeerPairing: (expected, input) => appService.rejectSecurePeerPairing(expected, input),
          activateSecurePeerPairing: (expected, input) => appService.activateSecurePeerPairing(expected, input),
          deactivateSecurePeerConnection: (expected, input) => appService.deactivateSecurePeerConnection(expected, input),
          forgetSecurePeerConnection: (expected, input) => appService.forgetSecurePeerConnection(expected, input),
          updateSecurePeerConnectionEndpoint: (expected, input, beforeWrite) => appService.updateSecurePeerConnectionEndpoint(expected, input, beforeWrite),
          publishSecurePeerRoute: (expected, input) => appService.publishSecurePeerRoute(expected, input),
          revokeSecurePeerRoute: (expected, input) => appService.revokeSecurePeerRoute(expected, input),
          secureTeamHubProxyFetch: (expected, basePath) => appService.secureTeamHubProxyFetch(expected, basePath),
          serverTeamHubProxyFetch: (expected, basePath) => appService.serverTeamHubProxyFetch(expected, basePath)
        },
        teamCacheRoot: join(app.getPath('userData'), 'team-cache')
      }))
      appLog('main', 'app service ready')
      serverSetup = registerIpc(service, updater, teamHub, {
        language,
        canvasPreviews,
        serviceForSender: senderId => embeddedPaneServices.get(senderId)?.service,
        notificationReady: () => appService.rendererReadyForNotificationRoutes(focusedAppWindow()),
        securePeerInviteReady: () => {
          const window = deepLinkWindow && !deepLinkWindow.isDestroyed() ? deepLinkWindow : focusedAppWindow()
          return window ? acceptSecurePeerInvites(window) : false
        }
      })
      appLog('main', 'IPC registered')
      session.defaultSession.setPermissionCheckHandler((webContents, permission) => permissionAllowed(permission, isAppWebContents(webContents)))
      session.defaultSession.setPermissionRequestHandler((webContents, permission, callback) => callback(permissionAllowed(permission, isAppWebContents(webContents))))
      session.defaultSession.protocol.handle('agentsdock-canvas', request => canvasPreviews.response(request.url))
      session.defaultSession.protocol.handle('agentsdock-media', async request => {
        const resource = parseMediaURL(request.url)
        if (!service || !resource) return mediaNotFoundResponse()
        const scopedService = [service, ...[...embeddedPaneServices.values()].map(runtime => runtime.service)]
          .find(candidate => candidate.matchesProfileScope(resource.profileId, resource.profileGeneration))
        if (!scopedService && !('attachmentId' in resource)) return mediaNotFoundResponse()
        try {
          if ('fileId' in resource) {
            return await scopedService!.mediaResponse(
              resource.profileId,
              resource.profileGeneration,
              resource.sessionId,
              resource.fileId,
              request
            )
          }
          if ('attachmentId' in resource) {
            if (!teamHub) return mediaNotFoundResponse()
            return await teamHub.teamAttachmentMediaResponse(resource, request)
          }
          return await scopedService!.workspaceMediaResponse(
            resource.profileId,
            resource.profileGeneration,
            resource.sessionId,
            resource.path,
            request
          )
        } catch {
          return mediaNotFoundResponse()
        }
      })
      createMenu(() => focusedAppWindow())
      openAdditionalWindow = openAppWindow
      openAppWindow()
      while (pendingNewWindows > 0) {
        pendingNewWindows -= 1
        openAppWindow()
      }
      service.start()
      updater.start()
      // The new app is already running. Reconcile its bundled server release
      // in the background; server state never blocks app installation/startup.
      const resumeCoordinatedUpdates = async (): Promise<void> => {
        let bundledRelease: SignedServerRelease | undefined
        const pairedRoot = join(process.resourcesPath, 'coordinated-release')
        const packagedMetadata = app.isPackaged
          ? JSON.parse(readFileSync(join(app.getAppPath(), 'package.json'), 'utf8')) as { agentsDock?: { coordinatedUpdates?: boolean } }
          : null
        if (packagedMetadata?.agentsDock?.coordinatedUpdates === true) {
          bundledRelease = {
            manifest_base64: readFileSync(join(pairedRoot, 'agents-server-npm-manifest.json')).toString('base64'),
            signature_base64: readFileSync(join(pairedRoot, 'agents-server-npm-manifest.sig')).toString('base64')
          }
        }
        await coordinatedUpdates!.resume(bundledRelease, app.getVersion())
      }
      void resumeCoordinatedUpdates().catch(error => {
        appLog('updater', 'could not resume coordinated updates', errorDetails(error))
        updater.setServerUpdateError(`Could not resume server updates: ${errorDetails(error).message}`)
      })
      appLog('main', 'window created and background services started')
    } catch (error) {
      const details = errorDetails(error)
      appLog('fatal', 'startup failed', details)
      dialog.showErrorBox(t('native.startupFailure'), `${details.message}\n\n${t('native.logPath', { path: join(app.getPath('userData'), 'logs', 'agentsdock.log') })}`)
      app.quit()
      return
    }

    app.on('activate', () => {
      language?.refreshSystemLocale()
      if (BrowserWindow.getAllWindows().length === 0) openAppWindow()
      else revealWindow(focusedAppWindow())
    })
    powerMonitor.on('resume', () => {
      language?.refreshSystemLocale()
      service?.resumeLiveUpdates()
    })
  }).catch(error => {
    appLog('fatal', 'app readiness failed', errorDetails(error))
    app.quit()
  })

  app.on('will-quit', () => {
    serverSetup?.cancel()
    updater.stop()
    service?.stop()
    for (const runtime of embeddedPaneServices.values()) runtime.dispose()
    embeddedPaneServices.clear()
    teamHub?.stop()
  })
  app.on('window-all-closed', () => app.quit())
}

function errorDetails(error: unknown): { message: string; stack?: string } {
  if (error instanceof Error) return { message: error.message, stack: error.stack }
  return { message: String(error) }
}

function installFolioLinuxIdentity(iconPath: string | undefined): void {
  if (process.platform !== 'linux') return
  // The dock matches this name. Without a desktop entry it shows a gear labeled agentsdock.
  const entryName = 'folio-leaf.desktop'
  app.setDesktopName(entryName)
  if (!iconPath) return
  try {
    const applications = join(app.getPath('home'), '.local', 'share', 'applications')
    const entryPath = join(applications, entryName)
    if (!shouldInstallFolioLinuxDesktopEntry(
      existsSync(entryPath),
      app.isPackaged,
      process.defaultApp === true
    )) return
    mkdirSync(applications, { recursive: true })
    const namespaces = unprivilegedNamespacesFromSysctl(
      readSysctl('/proc/sys/kernel/apparmor_restrict_unprivileged_userns'),
      readSysctl('/proc/sys/kernel/unprivileged_userns_clone')
    )
    const noSandbox = folioDesktopNeedsNoSandbox(chromeSandboxHelperReady(process.execPath), namespaces)
    const execPath = folioLinuxNeedsLaunchShim(noSandbox, app.isPackaged, process.defaultApp === true)
      ? installElectronLaunchShim(process.execPath, app.getAppPath())
      : process.execPath
    const command = folioLinuxDesktopCommand({
      packaged: app.isPackaged,
      execPath,
      appPath: app.getAppPath(),
      noSandbox,
      defaultApp: process.defaultApp === true
    })
    const installedIcon = installFolioLinuxIcon(iconPath, app.getPath('home'), 'folio-leaf')
    writeFileSync(entryPath, folioLinuxDesktopEntry(command, installedIcon))
  } catch (error) {
    appLog('main', 'could not install the Folio desktop entry', errorDetails(error))
  }
}

function folioWindowIconPath(): string | undefined {
  return [
    join(__dirname, 'folio-icon.png'),
    join(__dirname, '../../src/renderer/src/assets/folio-icon.png')
  ].find(candidate => existsSync(candidate))
}

interface EmbeddedPaneRuntime {
  service: AppService
  dispose(): void
}

function installEmbeddedPaneHost(
  window: BrowserWindow,
  primaryService: AppService,
  runtimes: Map<number, EmbeddedPaneRuntime>
): void {
  const pendingProfiles: string[] = []
  const profileForURL = (value: string): string | null => {
    try {
      const url = new URL(value)
      const devURL = process.env.ELECTRON_RENDERER_URL?.trim()
      const trustedDocument = app.isPackaged
        ? url.protocol === 'file:' && decodeURIComponent(url.pathname).endsWith('/out/renderer/index.html')
        : devURL
          ? url.origin === new URL(devURL).origin
          : url.protocol === 'file:' && decodeURIComponent(url.pathname).endsWith('/out/renderer/index.html')
      if (!trustedDocument || url.searchParams.get('embeddedPane') !== '1') return null
      const profileId = url.searchParams.get('profileId')?.trim() ?? ''
      return profileId && primaryService.settings.getProfile(profileId) ? profileId : null
    } catch {
      return null
    }
  }

  window.webContents.on('will-attach-webview', (event, webPreferences, params) => {
    const profileId = profileForURL(params.src)
    if (!profileId) {
      event.preventDefault()
      appLog('security', 'blocked an invalid embedded pane renderer', { url: params.src })
      return
    }
    pendingProfiles.push(profileId)
    webPreferences.preload = join(__dirname, '../preload/index.cjs')
    webPreferences.nodeIntegration = false
    webPreferences.nodeIntegrationInSubFrames = false
    webPreferences.contextIsolation = true
    webPreferences.sandbox = true
    webPreferences.webSecurity = true
    webPreferences.allowRunningInsecureContent = false
    webPreferences.devTools = !app.isPackaged
  })

  window.webContents.on('did-attach-webview', (_event, contents) => {
    const pendingProfileId = pendingProfiles.shift() ?? null
    const profileId = profileForURL(contents.getURL()) ?? pendingProfileId
    if (!profileId) {
      contents.close()
      return
    }
    runtimes.get(contents.id)?.dispose()
    const paneService = new AppService({
      settings: primaryService.settings,
      cache: primaryService.cache,
      initialProfileId: profileId,
      embeddedPane: true,
      localServerDiscovery: async () => []
    })
    const revokeTrust = registerTrustedEmbeddedRenderer(contents.id)
    const detach = paneService.addWebContents(contents)
    let disposed = false
    const dispose = () => {
      if (disposed) return
      disposed = true
      runtimes.delete(contents.id)
      detach()
      revokeTrust()
      paneService.stop()
    }
    runtimes.set(contents.id, { service: paneService, dispose })
    contents.setWindowOpenHandler(() => ({ action: 'deny' }))
    contents.on('will-navigate', event => event.preventDefault())
    contents.once('destroyed', dispose)
    paneService.start()
  })
}

function createWindow(cascade = 0): BrowserWindow {
  const platformWindowOptions = platformWindowChrome(process.platform)
  const leafDir = process.platform === 'win32' && app.isPackaged
    ? join(process.resourcesPath, 'leaf') : undefined
  const iconPath = leafDir ? join(leafDir, 'leaf-256.png') : folioWindowIconPath()
  const loadedIcon = iconPath ? nativeImage.createFromPath(iconPath) : null
  const windowIcon = loadedIcon && !loadedIcon.isEmpty()
    ? loadedIcon.resize({ width: 128, height: 128 }) : undefined
  const window = new BrowserWindow({
    width: 1500,
    height: 960,
    minWidth: 1040,
    minHeight: 680,
    show: false,
    title: 'Folio',
    ...(windowIcon ? { icon: windowIcon } : {}),
    autoHideMenuBar: process.platform !== 'darwin',
    ...platformWindowOptions,
    backgroundColor: '#171717',
    webPreferences: {
      preload: join(__dirname, '../preload/index.cjs'),
      contextIsolation: true,
      nodeIntegration: false,
      sandbox: true,
      webviewTag: true,
      spellcheck: true,
      devTools: !app.isPackaged,
      webSecurity: true,
      allowRunningInsecureContent: false,
      navigateOnDragDrop: false
    }
  })
  const rendererPath = join(__dirname, '../renderer/index.html')
  const rendererRecovery = !app.isPackaged && !process.env.ELECTRON_RENDERER_URL
    ? createRendererLoadRecovery({
        rendererPath,
        pathExists: existsSync,
        reload: () => window.loadFile(rendererPath),
        active: () => !window.isDestroyed()
      })
    : null

  if (leafDir) {
    window.setAppDetails({
      appId: 'io.github.programme184.Folio',
      appIconPath: join(leafDir, 'folio-leaf.ico'),
      relaunchCommand: '"' + process.execPath + '"',
      relaunchDisplayName: 'Folio'
    })
  }
  if (process.platform !== 'darwin') window.setMenuBarVisibility(false)
  window.once('ready-to-show', () => {
    if (windowIcon) window.setIcon(windowIcon)
    if (cascade > 0) {
      const [x, y] = window.getPosition()
      window.setPosition(x + cascade, y + cascade)
    }
    window.show()
  })
  window.webContents.on('preload-error', (_event, path, error) => appLog('preload', 'failed to load', { path, error: error.stack || error.message }))
  window.webContents.on('did-fail-load', (_event, code, description, url, isMainFrame) => {
    const recovering = rendererRecovery?.recover(code, url, isMainFrame) ?? false
    appLog('renderer', 'page load failed', { code, description, url, recovering })
  })
  window.once('closed', () => rendererRecovery?.dispose())
  window.webContents.on('render-process-gone', (_event, details) => appLog('renderer', 'process gone', details))
  window.webContents.on('unresponsive', () => appLog('renderer', 'window unresponsive'))
  window.webContents.on('responsive', () => appLog('renderer', 'window responsive again'))
  window.webContents.once('did-finish-load', () => {
    const path = process.env.AGENTSDOCK_CAPTURE_PATH
    if (!path) return
    setTimeout(() => void window.webContents.capturePage().then(image => writeFile(path, image.toPNG())), 1800)
  })
  window.webContents.setWindowOpenHandler(({ url }) => {
    void openExternalURL(url)
    return { action: 'deny' }
  })
  // Block navigation away from the app, but let the page reload itself so the
  // renderer can recover from a stale bundle or a failed lazy chunk.
  window.webContents.on('will-navigate', (event, url) => {
    if (url !== window.webContents.getURL()) event.preventDefault()
  })
  installWindowCloseFlush(window, {
    onTimeout: requestId => appLog('persistence', 'renderer close flush timed out', { requestId })
  })
  installNativeContextMenu(window)

  if (!app.isPackaged && process.env.ELECTRON_RENDERER_URL) {
    void window.loadURL(process.env.ELECTRON_RENDERER_URL)
  } else {
    void window.loadFile(rendererPath)
  }
  return window
}

function installNativeContextMenu(window: BrowserWindow): void {
  window.webContents.on('context-menu', (_event, params) => {
    const template: MenuItemConstructorOptions[] = []
    const separator = (): void => {
      if (template.length && template.at(-1)?.type !== 'separator') template.push({ type: 'separator' })
    }

    const workspacePath = workspacePathFromInternalLink(params.linkURL)
    if (workspacePath) {
      template.push({ label: t('native.copyPath'), click: () => clipboard.writeText(workspacePath) })
    } else if (params.linkURL) {
      template.push(
        { label: t('native.openLink'), enabled: isExternalURL(params.linkURL), click: () => void openExternalURL(params.linkURL) },
        { label: t('native.copyLink'), click: () => clipboard.writeText(params.linkURL) }
      )
    }

    if (params.mediaType === 'image') {
      separator()
      template.push({ label: t('native.copyImage'), click: () => window.webContents.copyImageAt(params.x, params.y) })
    }

    if (params.isEditable) {
      separator()
      template.push(
        { role: 'undo', enabled: params.editFlags.canUndo },
        { role: 'redo', enabled: params.editFlags.canRedo },
        { type: 'separator' },
        { role: 'cut', enabled: params.editFlags.canCut },
        { role: 'copy', enabled: params.editFlags.canCopy },
        { role: 'paste', enabled: params.editFlags.canPaste },
        { role: 'pasteAndMatchStyle', enabled: params.editFlags.canPaste },
        { role: 'delete', enabled: params.editFlags.canDelete },
        { type: 'separator' },
        { role: 'selectAll', enabled: params.editFlags.canSelectAll }
      )
    } else if (params.selectionText.trim()) {
      separator()
      template.push(
        { role: 'copy', enabled: params.editFlags.canCopy },
        { type: 'separator' },
        { role: 'selectAll', enabled: params.editFlags.canSelectAll }
      )
    }

    while (template.at(-1)?.type === 'separator') template.pop()
    if (template.length) Menu.buildFromTemplate(localizeNativeMenu(template)).popup({ window })
  })
}

function createMenu(window: () => BrowserWindow | null): void {
  const send = (command: string): void => window()?.webContents.send('native:menu', { command })
  const devViewItems: MenuItemConstructorOptions[] = app.isPackaged
    ? []
    : [{ role: 'reload' }, { role: 'forceReload' }, { role: 'toggleDevTools' }, { type: 'separator' }]
  const viewMenu: MenuItemConstructorOptions = {
    label: t('native.view'),
    submenu: [
      ...devViewItems,
      { role: 'resetZoom' },
      { role: 'zoomIn' },
      { role: 'zoomOut' },
      { type: 'separator' },
      { label: t('native.chatFont'), submenu: [
        { label: t('native.increaseSize'), accelerator: 'CmdOrCtrl+Alt+Plus', click: () => send('chat-font-increase') },
        { label: t('native.decreaseSize'), accelerator: 'CmdOrCtrl+Alt+-', click: () => send('chat-font-decrease') },
        { label: t('native.textSize'), submenu: [
          { label: '13 px', click: () => send('chat-font-size:13') },
          { label: '14 px', click: () => send('chat-font-size:14') },
          { label: '15 px', click: () => send('chat-font-size:15') },
          { label: '16 px', click: () => send('chat-font-size:16') },
          { label: '18 px', click: () => send('chat-font-size:18') },
          { label: '20 px', click: () => send('chat-font-size:20') },
          { label: '22 px', click: () => send('chat-font-size:22') },
          { label: '24 px', click: () => send('chat-font-size:24') }
        ] },
        { type: 'separator' },
        { label: t('native.systemFont'), click: () => send('chat-font-family:system') },
        { label: t('native.roundedFont'), click: () => send('chat-font-family:rounded') },
        { label: t('native.monospacedFont'), click: () => send('chat-font-family:mono') }
      ] },
      { type: 'separator' },
      { role: 'togglefullscreen' }
    ]
  }
  const applicationMenu: MenuItemConstructorOptions = process.platform === 'darwin'
    ? { role: 'appMenu', label: 'Folio', submenu: [
        { role: 'about' }, { type: 'separator' },
        { label: t('native.checkUpdates'), click: () => send('check-update') },
        { label: t('native.settings'), accelerator: shortcutAccelerator('settings'), click: () => send('settings') },
        { type: 'separator' }, { role: 'services' }, { type: 'separator' }, { role: 'hide' }, { role: 'hideOthers' }, { role: 'unhide' }, { type: 'separator' }, { role: 'quit' }
      ] }
    : { label: 'Folio', submenu: [
        { role: 'about' },
        { label: t('native.checkUpdates'), click: () => send('check-update') },
        { label: t('native.settings'), accelerator: shortcutAccelerator('settings'), click: () => send('settings') },
        { type: 'separator' }, { role: 'quit' }
      ] }
  Menu.setApplicationMenu(Menu.buildFromTemplate(localizeNativeMenu([
    applicationMenu,
    { role: 'fileMenu', submenu: [
      { label: t('native.newChat'), accelerator: shortcutAccelerator('newChat'), click: () => send('new-chat') },
      { label: t('native.openWorkspaceFile'), accelerator: shortcutAccelerator('openWorkspaceFile'), click: () => send('open-workspace-file') },
      { label: t('native.openLocalIde'), click: () => { void openLocalIdeFolder().catch(error => dialog.showErrorBox(t('native.openLocalIde'), errorDetails(error).message)) } },
      { label: t('native.attachFiles'), accelerator: shortcutAccelerator('attachFiles'), click: () => send('attach-files') },
      { type: 'separator' }, { label: t('native.close'), accelerator: shortcutAccelerator('closeSurface'), click: () => send('close-surface') }
    ] },
    createEditMenu(send),
    { label: t('native.chat'), submenu: [
      { label: t('native.switchChat'), accelerator: shortcutAccelerator('findChat'), click: () => send('find-chat') },
      { label: t('native.find'), accelerator: shortcutAccelerator('findInChat'), click: () => send('find-in-current-chat') },
      { label: t('native.nextWorkspaceTab'), accelerator: shortcutAccelerator('nextWorkspaceTab'), click: () => send('next-workspace-tab') },
      { label: t('native.previousWorkspaceTab'), accelerator: shortcutAccelerator('previousWorkspaceTab'), click: () => send('previous-workspace-tab') },
      { type: 'separator' },
      { label: t('native.toggleInspector'), accelerator: shortcutAccelerator('toggleInspector'), click: () => send('toggle-inspector') },
      { label: t('native.jumpLatest'), accelerator: shortcutAccelerator('jumpLatest'), click: () => send('jump-latest') }
    ] },
    { label: t('native.server'), submenu: [
      { label: t('native.nextServer'), accelerator: shortcutAccelerator('nextServer'), click: () => send('next-server') },
      { label: t('native.previousServer'), accelerator: shortcutAccelerator('previousServer'), click: () => send('previous-server') }
    ] },
    viewMenu,
    { role: 'windowMenu', submenu: [
      { role: 'minimize' },
      { role: 'zoom' },
      { type: 'separator' },
      ...(process.platform === 'darwin' ? [{ role: 'front' as const }] : [{ role: 'close' as const }])
    ] },
    { role: 'help', submenu: [
      { label: t('native.documentation'), click: () => void openExternalURL('https://github.com/ZhengyiLuo/AgentsDock') }
    ] }
  ])))
}

function isExternalURL(value: string): boolean {
  try {
    return ['http:', 'https:', 'mailto:'].includes(new URL(value).protocol)
  } catch {
    return false
  }
}

function mediaNotFoundResponse(): Response {
  return new Response('Not found', { status: 404, headers: { 'Cache-Control': 'no-store' } })
}

async function openExternalURL(value: string): Promise<void> {
  if (!isExternalURL(value)) return
  await shell.openExternal(value)
}
