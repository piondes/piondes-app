import { ref } from 'vue'
import { defineStore } from 'pinia'

import {
  fetchMultiroomStatus,
  setMultiroomSharing,
  startMultiroom,
  stopMultiroom,
  updateConfig,
  type MultiroomStatus,
} from '@/api/client'

export const useMultiroomStore = defineStore('multiroom', () => {
  const status = ref<MultiroomStatus | null>(null)
  const loading = ref(false)
  const error = ref<string | null>(null)

  async function loadStatus() {
    try {
      status.value = await fetchMultiroomStatus()
    } catch (err) {
      error.value = err instanceof Error ? err.message : String(err)
    }
  }

  /** Enregistre les réglages (adresse, port, latence), puis rejoint le
   * multiroom : un POST redémarre le client avec les réglages courants. */
  async function saveAndJoin(patch: {
    snapserver_host: string | null
    snapserver_port: number
    snapclient_latency: number
    snapclient_player?: string
  }) {
    loading.value = true
    error.value = null
    try {
      await updateConfig(patch)
      status.value = await startMultiroom()
    } catch (err) {
      error.value = err instanceof Error ? err.message : String(err)
    } finally {
      loading.value = false
    }
  }

  async function join() {
    loading.value = true
    error.value = null
    try {
      status.value = await startMultiroom()
    } catch (err) {
      error.value = err instanceof Error ? err.message : String(err)
    } finally {
      loading.value = false
    }
  }

  async function leave() {
    loading.value = true
    error.value = null
    try {
      status.value = await stopMultiroom()
    } catch (err) {
      error.value = err instanceof Error ? err.message : String(err)
    } finally {
      loading.value = false
    }
  }

  /** Mode « partage » : sources locales poussées vers le snapserver. */
  async function setSharing(enabled: boolean) {
    loading.value = true
    error.value = null
    try {
      status.value = await setMultiroomSharing(enabled)
    } catch (err) {
      error.value = err instanceof Error ? err.message : String(err)
    } finally {
      loading.value = false
    }
  }

  return {
    status,
    loading,
    error,
    loadStatus,
    saveAndJoin,
    join,
    leave,
    setSharing,
  }
})
