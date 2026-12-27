import type { AppConfig, SourceStatus } from '@/api/client'

/**
 * Client WebSocket temps réel unique vers le backend, reconnecté
 * automatiquement avec backoff exponentiel.
 */

interface RealtimeHandlers {
  onInit: (config: AppConfig, sources: SourceStatus[]) => void
  onEvent: (event: ServerEvent) => void
}

export type ServerEvent =
  | { type: 'config_changed' }
  | { type: 'source_changed' }
  | { type: 'volume_changed' }
  | { type: 'dsp_changed' }
  | { type: 'alarm_changed' }
  | { type: 'podcast_library_changed' }
  | { type: 'podcast_queue_changed' }
  | { type: 'podcast_playback_changed' }
  | { type: 'podcast_download_changed' }
  | { type: 'spectrum_changed' }

interface InitMessage {
  type: 'init'
  config: AppConfig
  sources: SourceStatus[]
}

interface RealtimeConnection {
  close: () => void
}

const MAX_BACKOFF_MS = 30_000
const BASE_BACKOFF_MS = 500

/** Délai avant une nouvelle tentative de connexion : 500 ms × 2^n,
 * plafonné à 30 s. Exporté pour les tests. */
export function backoffMs(attempt: number): number {
  return Math.min(BASE_BACKOFF_MS * 2 ** attempt, MAX_BACKOFF_MS)
}

/** Fabrique de WebSocket : injectable pour les tests. */
type SocketFactory = (url: string) => WebSocket

export function connectRealtime(
  handlers: RealtimeHandlers,
  createSocket: SocketFactory = (url) => new WebSocket(url),
): RealtimeConnection {
  let closed = false
  let attempt = 0
  let timer: ReturnType<typeof setTimeout> | null = null
  let socket: WebSocket | null = null

  const schedule = () => {
    timer = setTimeout(connect, backoffMs(attempt))
  }

  const connect = () => {
    if (closed) return
    const protocol = location.protocol === 'https:' ? 'wss' : 'ws'
    socket = createSocket(`${protocol}://${location.host}/api/ws`)

    socket.addEventListener('open', () => {
      attempt = 0
    })

    socket.addEventListener('message', (event) => {
      let message: InitMessage | ServerEvent
      try {
        message = JSON.parse(event.data as string) as InitMessage | ServerEvent
      } catch {
        return
      }
      if (message.type === 'init') {
        handlers.onInit(message.config, message.sources)
      } else {
        handlers.onEvent(message)
      }
    })

    socket.addEventListener('close', () => {
      if (!closed) {
        // Backoff avec le compteur courant (première reconnexion :
        // 500 ms), puis double pour les suivantes.
        schedule()
        attempt += 1
      }
    })

    socket.addEventListener('error', () => {
      socket?.close()
    })
  }

  connect()

  return {
    close: () => {
      closed = true
      if (timer) clearTimeout(timer)
      socket?.close()
    },
  }
}
