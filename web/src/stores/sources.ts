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

  /** Applique un instantané reçu par le WebSocket (message `init`). */
  function applySnapshot(cfg: AppConfig, srcs: SourceStatus[]) {
    config.value = cfg
    statuses.value = srcs
  }

  async function setActiveSource(kind: SourceKind) {
    const current = config.value
    if (!current || current.active_source === kind) return
    await saveConfig({ ...current, active_source: kind })
  }

  async function setVolume(value: number) {
    const current = config.value
    if (!current || current.volume === value) return
    await saveConfig({ ...current, volume: value })
  }

  async function saveConfig(newConfig: AppConfig) {
    error.value = null
    try {
      config.value = await updateConfig(newConfig)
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
    applySnapshot,
    setActiveSource,
    setVolume,
  }
})
