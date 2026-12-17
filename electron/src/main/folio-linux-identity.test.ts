import { existsSync, mkdirSync, mkdtempSync, readFileSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { describe, expect, it } from 'vitest'
import {
  configureLinuxPasswordStore,
  folioDesktopNeedsNoSandbox,
  folioLinuxDesktopCommand,
  folioLinuxDesktopEntry,
  folioLinuxNeedsLaunchShim,
  installElectronLaunchShim,
  installFolioLinuxIcon,
  removeLegacyFolioLinuxEntry,
  sandboxHelperIsReady,
  shouldInstallFolioLinuxDesktopEntry,
  unprivilegedNamespacesFromSysctl
} from './folio-linux-identity'

const file = (uid: number, mode: number) => ({ uid, mode, isFile: () => true })

describe('Folio linux launcher', () => {
  it('removes a generated old Folio entry while preserving a customized launcher', () => {
    const applications = mkdtempSync(join(tmpdir(), 'folio-launchers-'))
    const legacy = join(applications, 'folio.desktop')
    const generated = folioLinuxDesktopEntry('"/opt/Folio/folio"', 'folio')
    writeFileSync(legacy, generated.replace('Icon=folio', 'Icon=custom'))
    removeLegacyFolioLinuxEntry(applications)
    expect(existsSync(legacy)).toBe(true)
    writeFileSync(legacy, generated)
    removeLegacyFolioLinuxEntry(applications)
    expect(existsSync(legacy)).toBe(false)
  })

  it('changes the IDE desktop icon path when the image changes', () => {
    const home = mkdtempSync(join(tmpdir(), 'folio-ide-icon-'))
    const icon = join(home, 'icon.png')
    writeFileSync(icon, 'old')
    const previous = installFolioLinuxIcon(icon, home, 'folio-ide')
    writeFileSync(icon, 'new')
    const current = installFolioLinuxIcon(icon, home, 'folio-ide')
    expect(current).not.toBe(previous)
    expect(readFileSync(current, 'utf8')).toBe('new')
  })

  it('keeps an installed menu command when a development or second app instance starts', () => {
    expect(shouldInstallFolioLinuxDesktopEntry(false, false, true)).toBe(true)
    expect(shouldInstallFolioLinuxDesktopEntry(true, false, true)).toBe(false)
    expect(shouldInstallFolioLinuxDesktopEntry(true, true, true)).toBe(false)
    expect(shouldInstallFolioLinuxDesktopEntry(true, true, false)).toBe(true)
  })

  it('never rewrites a packaged executable into a development launch shim', () => {
    expect(folioLinuxNeedsLaunchShim(true, true, false)).toBe(false)
    expect(folioLinuxNeedsLaunchShim(true, false, true)).toBe(true)
    expect(folioLinuxNeedsLaunchShim(true, true, true)).toBe(true)
    expect(folioLinuxNeedsLaunchShim(false, false, true)).toBe(false)
  })
  it('detects a secure Linux password store without overriding an explicit backend', () => {
    const switches = new Map<string, string>()
    const commandLine = {
      hasSwitch: (name: string) => switches.has(name),
      appendSwitch: (name: string, value = '') => { switches.set(name, value) }
    }
    expect(configureLinuxPasswordStore('linux', commandLine, undefined)).toBe(true)
    expect(switches.get('password-store')).toBe('gnome-libsecret')
    switches.set('password-store', 'gnome-libsecret')
    expect(configureLinuxPasswordStore('linux', commandLine, 'ubuntu:GNOME')).toBe(false)
    expect(switches.get('password-store')).toBe('gnome-libsecret')
    switches.clear()
    expect(configureLinuxPasswordStore('linux', commandLine, 'KDE')).toBe(true)
    expect(switches.get('password-store')).toBe('detect')
    switches.clear()
    expect(configureLinuxPasswordStore('darwin', commandLine, undefined)).toBe(false)
    expect(switches.has('password-store')).toBe(false)
  })

  it('treats only a root setuid chrome-sandbox as ready', () => {
    expect(sandboxHelperIsReady(file(0, 0o104755))).toBe(true)
    expect(sandboxHelperIsReady(file(0, 0o100755))).toBe(false)
    expect(sandboxHelperIsReady(file(1000, 0o104755))).toBe(false)
    expect(sandboxHelperIsReady(null)).toBe(false)
  })

  it('needs --no-sandbox only when both sandbox paths are blocked', () => {
    expect(unprivilegedNamespacesFromSysctl('1', '1')).toBe(false)
    expect(unprivilegedNamespacesFromSysctl(null, '0')).toBe(false)
    expect(unprivilegedNamespacesFromSysctl(null, '1')).toBe(true)
    expect(unprivilegedNamespacesFromSysctl(null, null)).toBe(true)
    expect(folioDesktopNeedsNoSandbox(false, false)).toBe(true)
    expect(folioDesktopNeedsNoSandbox(true, false)).toBe(false)
    expect(folioDesktopNeedsNoSandbox(false, true)).toBe(false)
  })

  it('keeps the sandbox for a working helper and adds --no-sandbox for the menu launch that would otherwise abort', () => {
    const blocked = folioLinuxDesktopCommand({
      packaged: false,
      execPath: '/opt/electron',
      appPath: '/work/electron',
      noSandbox: true
    })
    expect(blocked).toBe('"/opt/electron" --no-sandbox "/work/electron"')
    const packaged = folioLinuxDesktopCommand({
      packaged: true,
      execPath: '/opt/Folio/folio',
      appPath: '/opt/Folio/resources/app',
      noSandbox: false
    })
    expect(packaged).toBe('"/opt/Folio/folio"')
    expect(packaged).not.toContain('--no-sandbox')
    const electron43Dev = folioLinuxDesktopCommand({
      packaged: true,
      defaultApp: true,
      execPath: '/opt/electron',
      appPath: '/work/electron',
      noSandbox: true
    })
    expect(electron43Dev).toBe('"/opt/electron" --no-sandbox "/work/electron"')
    expect(folioLinuxDesktopEntry(blocked, '/opt/folio-icon.png')).toContain(`Exec=${blocked}`)
    expect(folioLinuxDesktopEntry(blocked, 'folio')).toContain('Icon=folio')
  })

  it('installs the desktop icon outside app.asar at a shell-readable path', () => {
    const home = mkdtempSync(join(tmpdir(), 'folio-icon-home-'))
    const source = join(home, 'app.asar', 'out', 'main', 'folio-icon.png')
    const sourceBytes = Buffer.from('folio icon')
    mkdirSync(join(home, 'app.asar', 'out', 'main'), { recursive: true })
    writeFileSync(source, sourceBytes)

    const destination = installFolioLinuxIcon(source, home)

    expect(destination).toBe(join(home, '.local', 'share', 'icons', 'hicolor', '512x512', 'apps', 'folio.png'))
    expect(destination).not.toContain('app.asar')
    expect(readFileSync(destination)).toEqual(sourceBytes)
  })

  it('puts a shim in front of the Electron binary so a menu command without --no-sandbox still starts', () => {
    const dir = mkdtempSync(join(tmpdir(), 'folio-shim-'))
    const binary = join(dir, 'electron')
    writeFileSync(binary, Buffer.concat([Buffer.from([0x7f, 0x45, 0x4c, 0x46]), Buffer.from('binary')]))
    expect(installElectronLaunchShim(binary)).toBe(binary)
    expect(readFileSync(binary, 'utf8')).toContain('electron.bin" --no-sandbox')
    expect(readFileSync(join(dir, 'electron.real'), 'utf8')).toContain('electron.bin" --no-sandbox')
    expect(readFileSync(join(dir, 'electron.bin')).subarray(0, 4)).toEqual(Buffer.from([0x7f, 0x45, 0x4c, 0x46]))
    expect(installElectronLaunchShim(join(dir, 'electron.bin'))).toBe(binary)
    expect(installElectronLaunchShim(join(dir, 'electron.real'))).toBe(binary)
  })

  it('fills in the app directory when the saved menu command launches electron.real', () => {
    const dir = mkdtempSync(join(tmpdir(), 'folio-shim-app-'))
    const moved = join(dir, 'electron.real')
    writeFileSync(moved, Buffer.concat([Buffer.from([0x7f, 0x45, 0x4c, 0x46]), Buffer.from('binary')]))
    expect(installElectronLaunchShim(moved, '/work/electron')).toBe(join(dir, 'electron'))
    expect(readFileSync(join(dir, 'electron'), 'utf8')).toContain("app_dir='/work/electron'")
    expect(readFileSync(moved, 'utf8')).toContain("app_dir='/work/electron'")
    expect(readFileSync(moved, 'utf8')).toContain('electron.bin" --no-sandbox')
    expect(installElectronLaunchShim(join(dir, 'electron.bin'), "/work/o'electron")).toBe(join(dir, 'electron'))
    expect(readFileSync(moved, 'utf8')).toContain(`app_dir='/work/o'\\''electron'`)
    expect(readFileSync(join(dir, 'electron.bin')).subarray(0, 4)).toEqual(Buffer.from([0x7f, 0x45, 0x4c, 0x46]))
  })
})
