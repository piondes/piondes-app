import { computed, ref } from 'vue'
import { defineStore } from 'pinia'

import {
  fetchDabServices,
  fetchDabStatus,
  playDabService,
  startDab,
  stopDab,
  stopDabPlayback,
  type DabService,
  type DabStatus,
} from '@/api/client'

export const useDabStore = defineStore('dab', () => {
  const status = ref<DabStatus | null>(null)
  const services = ref<DabService[]>([])
  const loading = ref(false)
  const error = ref<string | null>(null)

  const currentSid = computed(() => status.value?.current?.sid ?? null)

  async function loadStatus() {
    try {
      status.value = await fetchDabStatus()
    } catch {
      // Le statut reste discret : l'erreur est portée par les actions.
    }
  }

  async function loadServices() {
    const current = status.value
    if (!current?.running) {
      services.value = []
      return
    }
    try {
      services.value = await fetchDabServices()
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

  async function play(sid: number) {
    if (currentSid.value === sid) return
    loading.value = true
    error.value = null
    try {
      status.value = await playDabService(sid)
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

  return {
    status,
    services,
    loading,
    error,
    currentSid,
    loadStatus,
    loadServices,
    start,
    stop,
    play,
    stopPlayback,
  }
})
