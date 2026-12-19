/**
 * Client HTTP typé vers l'API du backend Rust.
 * Les types reflètent la sérialisation serde du serveur (champs snake_case).
 */

export type SourceKind = 'dab' | 'spotify' | 'bluetooth' | 'multiroom'

export interface SourceStatus {
  kind: SourceKind
  available: boolean
  detail: string | null
}

export interface AppConfig {
  http_port: number
  active_source: SourceKind
  volume: number
  dab_channel: string
  snapserver_host: string | null
  multiroom_sharing: boolean
  soloist_ws_port: number
  bluetooth_name: string
}

/** Libellés affichés dans l'UI (interface en français). */
export const SOURCE_LABELS: Record<SourceKind, string> = {
  dab: 'Radio DAB+',
  spotify: 'Spotify',
  bluetooth: 'Bluetooth',
  multiroom: 'Multiroom',
}

export const SOURCE_ORDER: SourceKind[] = ['dab', 'spotify', 'bluetooth', 'multiroom']

async function requestJson<T>(path: string): Promise<T> {
  const response = await fetch(path)
  if (!response.ok) {
    throw new Error(`GET ${path} a échoué (${response.status})`)
  }
  return (await response.json()) as T
}

export function fetchSources(): Promise<SourceStatus[]> {
  return requestJson<SourceStatus[]>('/api/sources')
}

export function fetchConfig(): Promise<AppConfig> {
  return requestJson<AppConfig>('/api/config')
}

export async function updateConfig(config: AppConfig): Promise<AppConfig> {
  const response = await fetch('/api/config', {
    method: 'PUT',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify(config),
  })
  if (!response.ok) {
    const detail = await response.text()
    throw new Error(`PUT /api/config a échoué (${response.status}) : ${detail}`)
  }
  return (await response.json()) as AppConfig
}
