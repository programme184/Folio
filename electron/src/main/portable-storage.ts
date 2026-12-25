import { existsSync, mkdirSync } from 'node:fs'
import { join } from 'node:path'
import type { App } from 'electron'
import { PORTABLE_DATA_MARKER } from './user-data-path'

/** Configure before ready or creating any Chromium session. Never fall back to app data. */
export function configurePortableStorage(
  app: Pick<App, 'isPackaged' | 'setPath' | 'commandLine'>,
  resourcesPath: string,
  userDataPath: string
): boolean {
  if (!app.isPackaged || !existsSync(join(resourcesPath, PORTABLE_DATA_MARKER))) return false
  const paths = {
    userData: userDataPath,
    sessionData: join(userDataPath, 'cache', 'chromium'),
    logs: join(userDataPath, 'logs'),
    crashDumps: join(userDataPath, 'crashes'),
    temp: join(userDataPath, 'temp'),
    downloads: join(userDataPath, 'downloads')
  }
  for (const [name, path] of Object.entries(paths)) {
    mkdirSync(path, { recursive: true })
    app.setPath(name, path)
  }
  app.commandLine.appendSwitch('disk-cache-dir', join(userDataPath, 'cache', 'http'))
  process.env.TEMP = paths.temp
  process.env.TMP = paths.temp
  process.env.TMPDIR = paths.temp
  return true
}
