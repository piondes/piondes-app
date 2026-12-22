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

export function connectRealtime(handlers: RealtimeHandlers): RealtimeConnection {
  let closed = false
  let attempt = 0
  let timer: ReturnType<typeof setTimeout> | null = null
  let socket: WebSocket | null = null

  const schedule = () => {
    const backoff = Math.min(BASE_BACKOFF_MS * 2 ** attempt, MAX_BACKOFF_MS)
    timer = setTimeout(connect, backoff)
  }

  const connect = () => {
    if (closed) return
    const protocol = location.protocol === 'https:' ? 'wss' : 'ws'
    socket = new WebSocket(`${protocol}://${location.host}/api/ws`)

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
        attempt += 1
        schedule()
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
