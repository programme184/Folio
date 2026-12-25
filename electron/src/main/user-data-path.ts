import { existsSync } from 'node:fs'
import { isAbsolute, join, relative, resolve, sep } from 'node:path'

export const ADHOC_ISOLATION_MARKER = 'adhoc-isolated-user-data'
export const ADHOC_ISOLATED_USER_DATA_DIRECTORY = 'agentsdock-electron-local-adhoc'
export const PORTABLE_DATA_MARKER = 'folio-portable-data'

export function resolveUserDataPath(
  appDataPath: string,
  resourcesPath: string,
  packaged: boolean,
  requestedPath: string | undefined,
  pathExists: (path: string) => boolean = existsSync
): string {
  if (packaged && pathExists(join(resourcesPath, ADHOC_ISOLATION_MARKER))) {
    // A marked ad-hoc bundle must not be able to opt back into production
    // credentials through an inherited environment variable.
    return join(appDataPath, ADHOC_ISOLATED_USER_DATA_DIRECTORY)
  }
  if (packaged && pathExists(join(resourcesPath, PORTABLE_DATA_MARKER))) {
    const root = resolve(resourcesPath, '../..', 'data')
    const requested = requestedPath?.trim()
    if (requested && isAbsolute(requested)) {
      const suffix = relative(root, requested)
      if (!isAbsolute(suffix) && suffix !== '..' && !suffix.startsWith(`..${sep}`)) return resolve(requested)
    }
    return root
  }
  return requestedPath?.trim() || join(appDataPath, 'agentsdock-electron')
}
