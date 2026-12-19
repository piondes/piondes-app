import { ref } from 'vue'
import { defineStore } from 'pinia'

import {
  fetchRadioStations,
  fetchRadioStatus,
  importRadioPlaylist,
  importRadioPlaylistContent,
  playRadio,
  removeRadioStation,
  stopRadioPlayback,
  toggleRadioFavorite,
  type RadioStation,
  type RadioStatus,
} from '@/api/client'

export const useRadioStore = defineStore('radio', () => {
  const status = ref<RadioStatus | null>(null)
  const stations = ref<RadioStation[]>([])
  const loading = ref(false)
  const error = ref<string | null>(null)

  async function loadStatus() {
    try {
      status.value = await fetchRadioStatus()
    } catch {
      // Le statut reste discret : l'erreur est portée par les actions.
    }
  }

  async function loadStations() {
    try {
      stations.value = await fetchRadioStations()
    } catch (err) {
      error.value = err instanceof Error ? err.message : String(err)
    }
  }

  async function importPlaylist(url: string) {
    if (!url.trim()) return
    loading.value = true
    error.value = null
    try {
      stations.value = await importRadioPlaylist(url)
    } catch (err) {
      error.value = err instanceof Error ? err.message : String(err)
    } finally {
      loading.value = false
    }
  }

  /** Import d'un fichier playlist téléversé depuis l'ordinateur. */
  async function importContent(content: string) {
    if (!content.trim()) return
    loading.value = true
    error.value = null
    try {
      stations.value = await importRadioPlaylistContent(content)
    } catch (err) {
      error.value = err instanceof Error ? err.message : String(err)
    } finally {
      loading.value = false
    }
  }

  async function toggleFavorite(url: string) {
    error.value = null
    try {
      stations.value = await toggleRadioFavorite(url)
    } catch (err) {
      error.value = err instanceof Error ? err.message : String(err)
    }
  }

  async function removeStation(url: string) {
    error.value = null
    try {
      stations.value = await removeRadioStation(url)
    } catch (err) {
      error.value = err instanceof Error ? err.message : String(err)
    }
  }

  async function play(url: string) {
    loading.value = true
    error.value = null
    try {
      status.value = await playRadio(url)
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
      status.value = await stopRadioPlayback()
    } catch (err) {
      error.value = err instanceof Error ? err.message : String(err)
    } finally {
      loading.value = false
    }
  }

  return {
    status,
    stations,
    loading,
    error,
    loadStatus,
    loadStations,
    importPlaylist,
    importContent,
    toggleFavorite,
    removeStation,
    play,
    stopPlayback,
  }
})
