import type { Session } from '@shared/types'
import { orderedActiveSessions, rankSessionsForSearch } from './sessions'

export function composerChatTargets(sessions: Session[], folderOrder: string[], sourceId: string, query: string, backends: readonly Session['backend'][]) {
  const active = orderedActiveSessions(sessions, folderOrder).filter(candidate => candidate.id !== sourceId && !candidate.archived && backends.includes(candidate.backend))
  return rankSessionsForSearch(active, query, new Set())
}
