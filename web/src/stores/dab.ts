import { computed, ref } from 'vue'
import { defineStore } from 'pinia'

import {
  addDabFavorite,
  cancelDabScan,
  fetchDabFavorites,
  fetchDabScan,
  fetchDabServices,
  fetchDabStatus,
  playDabService,
  removeDabFavorite,
  startDab,
  startDabScan,
  stopDab,
  stopDabPlayback,
  type DabFavorite,
  type DabService,
  type DabStatus,
  type ScanStatus,
} from '@/api/client'

export const useDabStore = defineStore('dab', () => {
  const status = ref<DabStatus | null>(null)
  const services = ref<DabService[]>([])
  const scan = ref<ScanStatus | null>(null)
  const favorites = ref<DabFavorite[]>([])
  const loading = ref(false)
  const error = ref<string | null>(null)

  const currentSid = computed(() => status.value?.current?.sid ?? null)
  const scanning = computed(() => scan.value?.phase === 'running')

  async function loadStatus() {
    try {
      status.value = await fetchDabStatus()
    } catch {
      // Le statut reste discret : l'erreur est portée par les actions.
    }
  }

  async function loadServices() {
    const current = status.value
    if (!current?.running || current.scanning) {
      services.value = []
      return
    }
    try {
      services.value = await fetchDabServices()
    } catch (err) {
      error.value = err instanceof Error ? err.message : String(err)
    }
  }

  async function loadScan() {
    try {
      scan.value = await fetchDabScan()
    } catch {
      // silencieux : rafraîchi par le polling
    }
  }

  async function loadFavorites() {
    try {
      favorites.value = await fetchDabFavorites()
    } catch (err) {
      error.value = err instanceof Error ? err.message : String(err)
    }
  }

  async function start(channel?: string) {
    loading.value = true
    error.value = null
    try {
      status.value = await startDab(channel)
      services.value = await fetchDabServices()
    } catch (err) {
      error.value = err instanceof Error ? err.message : String(err)
    } finally {
      loading.value = false
    }
  }

  async function stop() {
    loading.value = true
    error.value = null
    try {
      status.value = await stopDab()
      services.value = []
    } catch (err) {
      error.value = err instanceof Error ? err.message : String(err)
    } finally {
      loading.value = false
    }
  }

  async function play(sid: string, channel?: string) {
    if (currentSid.value === sid && status.value?.channel === channel) return
    loading.value = true
    error.value = null
    try {
      status.value = await playDabService(sid, channel)
      await loadServices()
    } catch (err) {
      error.value = err instanceof Error ? err.message : String(err)
    } finally {
      loading.value = false
    }
  }

  async function stopPlayback() {
    loading.value = true
    error.value = null
    try {
      status.value = await stopDabPlayback()
    } catch (err) {
      error.value = err instanceof Error ? err.message : String(err)
    } finally {
      loading.value = false
    }
  }

  async function scanAllChannels() {
    loading.value = true
    error.value = null
    try {
      scan.value = await startDabScan()
    } catch (err) {
      error.value = err instanceof Error ? err.message : String(err)
    } finally {
      loading.value = false
    }
  }

  async function cancelScan() {
    try {
      scan.value = await cancelDabScan()
    } catch (err) {
      error.value = err instanceof Error ? err.message : String(err)
    }
  }

  function isFavorite(channel: string, sid: string): boolean {
    return favorites.value.some((f) => f.channel === channel && f.sid === sid)
  }

  async function toggleFavorite(hit: { channel: string; sid: string; label: string }) {
    error.value = null
    try {
      if (isFavorite(hit.channel, hit.sid)) {
        favorites.value = await removeDabFavorite(hit.channel, hit.sid)
      } else {
        favorites.value = await addDabFavorite(hit)
      }
    } catch (err) {
      error.value = err instanceof Error ? err.message : String(err)
    }
  }

  async function removeFavorite(favorite: DabFavorite) {
    error.value = null
    try {
      favorites.value = await removeDabFavorite(favorite.channel, favorite.sid)
    } catch (err) {
      error.value = err instanceof Error ? err.message : String(err)
    }
  }

  return {
    status,
    services,
    scan,
    favorites,
    loading,
    error,
    currentSid,
    scanning,
    loadStatus,
    loadServices,
    loadScan,
    loadFavorites,
    start,
    stop,
    play,
    stopPlayback,
    scanAllChannels,
    cancelScan,
    isFavorite,
    toggleFavorite,
    removeFavorite,
  }
})
