import { computed, ref } from 'vue'
import { defineStore } from 'pinia'

import {
  addFmPreset,
  cancelFmScan,
  fetchFmPresets,
  fetchFmScan,
  fetchFmStatus,
  installRedsea,
  removeFmPreset,
  seekFm,
  startFm,
  startFmScan,
  stopFm,
  type FmPreset,
  type FmScanStatus,
  type FmStatus,
} from '@/api/client'

export const useFmStore = defineStore('fm', () => {
  const status = ref<FmStatus | null>(null)
  const presets = ref<FmPreset[]>([])
  const scan = ref<FmScanStatus | null>(null)
  const loading = ref(false)
  const installing = ref(false)
  const error = ref<string | null>(null)

  const running = computed(() => status.value?.running ?? false)
  const scanning = computed(() => scan.value?.phase === 'running')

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

  async function loadScan() {
    try {
      scan.value = await fetchFmScan()
    } catch {
      // silencieux : rafraîchi par le polling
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

  /** Démarre le scan de bande (~10 s, en tâche de fond côté serveur). */
  async function scanBand() {
    error.value = null
    try {
      scan.value = await startFmScan()
    } catch (err) {
      error.value = err instanceof Error ? err.message : String(err)
    }
  }

  async function cancelScan() {
    try {
      scan.value = await cancelFmScan()
    } catch (err) {
      error.value = err instanceof Error ? err.message : String(err)
    }
  }

  /** Station suivante/précédente (balayage puis accord, ~10 s). */
  async function seek(up: boolean) {
    loading.value = true
    error.value = null
    try {
      status.value = await seekFm(up)
    } catch (err) {
      error.value = err instanceof Error ? err.message : String(err)
    } finally {
      loading.value = false
    }
  }

  /** Installe redsea (RDS) depuis la release piondes, sans root. */
  async function installRedseaBinary() {
    installing.value = true
    error.value = null
    try {
      await installRedsea()
      await loadStatus()
    } catch (err) {
      error.value = err instanceof Error ? err.message : String(err)
    } finally {
      installing.value = false
    }
  }

  return {
    status,
    presets,
    scan,
    loading,
    installing,
    error,
    running,
    scanning,
    loadStatus,
    loadPresets,
    loadScan,
    start,
    stop,
    addPreset,
    deletePreset,
    scanBand,
    cancelScan,
    seek,
    installRedsea: installRedseaBinary,
  }
})
