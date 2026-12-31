import type {
  ServerSetupCapabilities, ServerSetupDiagnostics, ServerSetupInput,
  ServerSetupProgress, ServerSetupResult
} from '../shared/types'

const reason = 'The legacy server installer has been retired. Connect to an existing Rust server.'

// Keep older renderer calls deterministic without downloading or running an installer.
export class ServerSetupManager {
  capabilities(): ServerSetupCapabilities {
    return { available: false, local: false, ssh: false, reason }
  }

  configuredSSHHosts(): string[] { return [] }
  diagnostics(): ServerSetupDiagnostics { return { logPath: '', state: 'idle', tail: [] } }
  cancel(): boolean { return false }
  async run(_input: ServerSetupInput, _progress: (value: ServerSetupProgress) => void): Promise<ServerSetupResult> {
    throw new Error(reason)
  }
}
