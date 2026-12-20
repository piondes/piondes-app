import { computed, ref } from 'vue'
import { defineStore } from 'pinia'

import {
  fetchConfig,
  fetchSources,
  updateConfig,
  type AppConfig,
  type SourceKind,
  type SourceStatus,
} from '@/api/client'

export const useSourcesStore = defineStore('sources', () => {
  const config = ref<AppConfig | null>(null)
  const statuses = ref<SourceStatus[]>([])
  const loading = ref(false)
  const error = ref<string | null>(null)

  const activeSource = computed<SourceKind | null>(() => config.value?.active_source ?? null)
  const volume = computed(() => config.value?.volume ?? null)

  async function load() {
    loading.value = true
    error.value = null
    try {
      const [cfg, srcs] = await Promise.all([fetchConfig(), fetchSources()])
      config.value = cfg
      statuses.value = srcs
    } catch (err) {
      error.value = err instanceof Error ? err.message : String(err)
    } finally {
      loading.value = false
    }
  }

  /**
   * Resynchronisation silencieuse (événements temps réel) : mêmes données
   * que load() mais sans faire clignoter l'indicateur « chargement » de
   * l'en-tête à chaque événement serveur.
   */
  async function resync() {
    try {
      const [cfg, srcs] = await Promise.all([fetchConfig(), fetchSources()])
      config.value = cfg
      statuses.value = srcs
    } catch {
      // Silencieux : la prochaine tentative suit le prochain événement.
    }
  }

  /** Applique un instantané reçu par le WebSocket (message `init`). */
  function applySnapshot(cfg: AppConfig, srcs: SourceStatus[]) {
    config.value = cfg
    statuses.value = srcs
  }

  async function setActiveSource(kind: SourceKind) {
    if (config.value?.active_source === kind) return
    await saveConfig({ active_source: kind })
  }

  async function setVolume(value: number) {
    if (config.value?.volume === value) return
    await saveConfig({ volume: value })
  }

  async function saveConfig(patch: Partial<AppConfig>) {
    error.value = null
    try {
      config.value = await updateConfig(patch)
    } catch (err) {
      error.value = err instanceof Error ? err.message : String(err)
    }
  }

  return {
    config,
    statuses,
    loading,
    error,
    activeSource,
    volume,
    load,
    resync,
    applySnapshot,
    setActiveSource,
    setVolume,
  }
})
