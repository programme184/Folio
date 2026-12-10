/** Messages exchanged with a separately isolated Code OSS workbench. */
export const IDE_BRIDGE_VERSION = 1 as const

interface Envelope {
  version: typeof IDE_BRIDGE_VERSION
  instanceId: string
}

export type IdeRequest = Envelope & { requestId: string } & (
  | { kind: 'workspace.open'; root: string }
  | { kind: 'file.open'; path: string; line?: number; column?: number }
  | { kind: 'chat.focus'; sessionId: string }
)

export type IdeEvent = Envelope & (
  | { kind: 'ready'; root: string }
  | { kind: 'file.active'; path: string; line?: number; column?: number }
  | { kind: 'error'; requestId?: string; code: string; message: string }
)

export interface IdeOwner {
  serverIdentity: string
  profileGeneration: number
  root: string
  instanceId: string
}

/** Discard events from a disposed workbench or a previous server selection. */
export function ideEventBelongsToOwner(event: IdeEvent, current: IdeOwner, expected: IdeOwner): boolean {
  return event.instanceId === expected.instanceId
    && current.instanceId === expected.instanceId
    && current.serverIdentity === expected.serverIdentity
    && current.profileGeneration === expected.profileGeneration
    && current.root === expected.root
}

/** Validate untrusted cross-workbench messages before dispatching them. */
export function parseIdeEvent(value: unknown): IdeEvent | null {
  if (!isRecord(value) || value.version !== IDE_BRIDGE_VERSION || !nonempty(value.instanceId)) return null
  if (value.kind === 'ready' && nonempty(value.root)) return value as unknown as IdeEvent
  if (value.kind === 'file.active' && nonempty(value.path) && position(value.line) && position(value.column)) return value as unknown as IdeEvent
  if (value.kind === 'error' && nonempty(value.code) && typeof value.message === 'string'
    && (value.requestId === undefined || nonempty(value.requestId))) return value as unknown as IdeEvent
  return null
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return value !== null && typeof value === 'object' && !Array.isArray(value)
}

function nonempty(value: unknown): value is string {
  return typeof value === 'string' && value.length > 0 && value.length <= 4096
}

function position(value: unknown): boolean {
  return value === undefined || (Number.isSafeInteger(value) && (value as number) >= 1)
}
