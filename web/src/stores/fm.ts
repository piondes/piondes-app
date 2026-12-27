import { computed, ref } from 'vue'
import { defineStore } from 'pinia'

import {
  addFmPreset,
  fetchFmPresets,
  fetchFmStatus,
  removeFmPreset,
  startFm,
  stopFm,
  type FmPreset,
  type FmStatus,
} from '@/api/client'

export const useFmStore = defineStore('fm', () => {
  const status = ref<FmStatus | null>(null)
  const presets = ref<FmPreset[]>([])
  const loading = ref(false)
  const error = ref<string | null>(null)

  const running = computed(() => status.value?.running ?? false)

  async function loadStatus() {
    try {
      status.value = await fetchFmStatus()
    } catch {
      // Le statut reste discret : l'erreur est portée par les actions.
    }
  }

  async function loadPresets() {
    try {
      presets.value = await fetchFmPresets()
    } catch (err) {
      error.value = err instanceof Error ? err.message : String(err)
    }
  }

  /** Accorde une fréquence (absente = dernière persistée) et joue. */
  async function start(freqMhz?: number) {
    loading.value = true
    error.value = null
    try {
      status.value = await startFm(freqMhz)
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
      status.value = await stopFm()
    } catch (err) {
      error.value = err instanceof Error ? err.message : String(err)
    } finally {
      loading.value = false
    }
  }

  /** Ajoute (ou met à jour) un preset ; le nom est la clé. */
  async function addPreset(name: string, freqMhz: number) {
    error.value = null
    try {
      presets.value = await addFmPreset({ name, freq_mhz: freqMhz })
    } catch (err) {
      error.value = err instanceof Error ? err.message : String(err)
    }
  }

  async function deletePreset(name: string) {
    error.value = null
    try {
      presets.value = await removeFmPreset(name)
    } catch (err) {
      error.value = err instanceof Error ? err.message : String(err)
    }
  }

  return {
    status,
    presets,
    loading,
    error,
    running,
    loadStatus,
    loadPresets,
    start,
    stop,
    addPreset,
    deletePreset,
  }
})
