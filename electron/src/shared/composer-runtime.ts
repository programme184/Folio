import type { RuntimeCatalog, Session } from './types'
import { runtimeCatalogOptions, runtimeEffortOptions, sessionRuntimeForNextTurn } from './runtime-catalog'

/** Both composers must display the saved next-turn settings, including pending endpoints. */
export function composerRuntimeChoices(catalog: RuntimeCatalog | null | undefined, active: Session) {
  const session = sessionRuntimeForNextTurn(active)
  const provider = session.provider_connection === 'custom' ? 'custom' : session.codex_provider
  const custom = session.provider_connection_catalog ?? session.codex_provider_catalog
  return {
    session,
    models: runtimeCatalogOptions(catalog, session.backend, 'models', session.model, provider, custom),
    efforts: runtimeEffortOptions(catalog, session.backend, session.model, session.effort, provider, custom)
  }
}
