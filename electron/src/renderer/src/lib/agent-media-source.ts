import { useCallback, useSyncExternalStore } from 'react'
import { effectiveFileContentType } from '@shared/file-content-type'
import type { AgentFile } from '@shared/types'

const unsubscribe = () => undefined

export function useAgentMediaSource(profileId: string | null | undefined, generation: number, sessionId: string, file: AgentFile | null) {
  const subscribe = useCallback((listener: () => void) => {
    if (!profileId || !file || !/^(image|video)\//.test(effectiveFileContentType(file))) return unsubscribe
    return window.agentsDock.files.subscribeMediaURL?.(profileId, generation, sessionId, file, listener) ?? unsubscribe
  }, [profileId, generation, sessionId, file])
  const snapshot = useCallback(() => profileId && file
    ? window.agentsDock.files.mediaURL(profileId, generation, sessionId, file.id)
    : undefined, [profileId, generation, sessionId, file])
  return useSyncExternalStore(subscribe, snapshot)
}
