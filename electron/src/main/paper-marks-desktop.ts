import { mkdirSync, readFileSync, renameSync, unlinkSync, writeFileSync } from 'node:fs'
import { dirname, join } from 'node:path'
import { randomUUID } from 'node:crypto'
import { app } from 'electron'
import { createPaperMarkStore, type PaperMarkStore } from './paper-marks'

export function createDesktopPaperMarkStore(): PaperMarkStore {
  const file = () => join(app.getPath('userData'), 'paper-marks.json')
  return createPaperMarkStore({
    read() {
      try {
        return readFileSync(file(), 'utf8')
      } catch (error) {
        if ((error as NodeJS.ErrnoException).code !== 'ENOENT') throw error
        return null
      }
    },
    write(contents, migration) {
      mkdirSync(dirname(file()), { recursive: true })
      const atomic = (path: string, data: string) => {
        const temporary = path + '.' + randomUUID() + '.tmp'
        try {
          writeFileSync(temporary, data, { flag: 'wx', mode: 0o600, flush: true })
          renameSync(temporary, path)
        } finally {
          try { unlinkSync(temporary) } catch { /* already renamed */ }
        }
      }
      let previous: string | undefined
      try { previous = readFileSync(file(), 'utf8') } catch (error) {
        if ((error as NodeJS.ErrnoException).code !== 'ENOENT') throw error
      }
      if (previous !== undefined) {
        atomic(file() + '.bak', previous)
        if (migration) {
          try { writeFileSync(file() + '.before-path-migration', previous, { flag: 'wx', mode: 0o600, flush: true }) }
          catch (error) { if ((error as NodeJS.ErrnoException).code !== 'EEXIST') throw error }
        }
      }
      atomic(file(), contents)
    }
  })
}
