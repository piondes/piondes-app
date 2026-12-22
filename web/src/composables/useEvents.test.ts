// @vitest-environment jsdom
/**
 * Tests du client temps réel (composables/useEvents) : reconnexion avec
 * backoff (TEST-03), dispatch des messages init/événements, arrêt
 * propre sans reconnexion.
 */
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { backoffMs, connectRealtime } from './useEvents'
import type { AppConfig, SourceStatus } from '@/api/client'

/** WebSocket factice : on retient les listeners pour déclencher les
 * événements à la main. */
class FakeWebSocket {
  static instances: FakeWebSocket[] = []
  listeners = new Map<string, EventListener[]>()
  sent: string[] = []
  closed = false

  constructor() {
    FakeWebSocket.instances.push(this)
  }

  addEventListener(type: string, listener: EventListener) {
    this.listeners.set(type, [...(this.listeners.get(type) ?? []), listener])
  }

  removeEventListener() {
    /* non utilisé */
  }

  close() {
    if (this.closed) return
    this.closed = true
    this.fire('close', undefined)
  }

  fire(type: string, data?: string) {
    for (const listener of this.listeners.get(type) ?? []) {
      listener(new MessageEvent(type, { data }))
    }
  }
}

const config = {} as AppConfig
const sources = [] as SourceStatus[]

describe('backoffMs', () => {
  it('croît exponentiellement puis plafonne à 30 s', () => {
    expect(backoffMs(0)).toBe(500)
    expect(backoffMs(1)).toBe(1000)
    expect(backoffMs(2)).toBe(2000)
    expect(backoffMs(10)).toBe(30_000)
    expect(backoffMs(50)).toBe(30_000)
  })
})

describe('connectRealtime', () => {
  beforeEach(() => {
    FakeWebSocket.instances = []
    vi.useFakeTimers()
  })

  afterEach(() => {
    vi.useRealTimers()
  })

  it('dispatch le message init puis les événements serveur', () => {
    const onInit = vi.fn()
    const onEvent = vi.fn()
    connectRealtime({ onInit, onEvent }, () => new FakeWebSocket() as unknown as WebSocket)

    const socket = FakeWebSocket.instances.at(0)
    socket?.fire('message', JSON.stringify({ type: 'init', config, sources }))
    expect(onInit).toHaveBeenCalledWith(config, sources)

    socket?.fire('message', JSON.stringify({ type: 'volume_changed' }))
    expect(onEvent).toHaveBeenCalledWith({ type: 'volume_changed' })

    // Un message non JSON est ignoré sans lever d'erreur.
    socket?.fire('message', 'pas du json')
    expect(onEvent).toHaveBeenCalledTimes(1)
  })

  it('se reconnecte avec backoff après une coupure', () => {
    const onEvent = vi.fn()
    connectRealtime({ onInit: () => {}, onEvent }, () => new FakeWebSocket() as unknown as WebSocket)

    const first = FakeWebSocket.instances.at(0)
    first?.close()
    expect(FakeWebSocket.instances).toHaveLength(1)

    // Première reconnexion après 500 ms (backoff initial).
    vi.advanceTimersByTime(500)
    expect(FakeWebSocket.instances).toHaveLength(2)

    // Échec à nouveau : la deuxième attente double (1 s).
    FakeWebSocket.instances.at(1)?.close()
    vi.advanceTimersByTime(500)
    expect(FakeWebSocket.instances).toHaveLength(2)
    vi.advanceTimersByTime(500)
    expect(FakeWebSocket.instances).toHaveLength(3)

    // Une connexion réussie remet le compteur à zéro.
    FakeWebSocket.instances.at(2)?.fire('open', undefined)
    FakeWebSocket.instances.at(2)?.close()
    vi.advanceTimersByTime(500)
    expect(FakeWebSocket.instances).toHaveLength(4)
  })

  it('ne se reconnecte pas après une fermeture volontaire', () => {
    const connection = connectRealtime(
      { onInit: () => {}, onEvent: () => {} },
      () => new FakeWebSocket() as unknown as WebSocket,
    )
    connection.close()
    vi.advanceTimersByTime(60_000)
    expect(FakeWebSocket.instances).toHaveLength(1)
    expect(FakeWebSocket.instances.at(0)?.closed).toBe(true)
  })
})
