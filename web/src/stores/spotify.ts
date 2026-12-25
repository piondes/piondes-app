import { computed, ref } from 'vue'
import { defineStore } from 'pinia'

import {
  fetchSpotify,
  installSoloist,
  spotifyActivate,
  spotifyNext,
  spotifyPause,
  spotifyPlay,
  spotifyPrev,
  spotifySeek,
  spotifySetRepeat,
  spotifySetShuffle,
  spotifySetVolume,
  startSpotify,
  stopSpotify,
  updateConfig,
  type AppConfig,
  type SpotifyState,
} from '@/api/client'

export const useSpotifyStore = defineStore('spotify', () => {
  const state = ref<SpotifyState | null>(null)
  const loading = ref(false)
  const error = ref<string | null>(null)
  /** Téléchargement de Soloist en cours (page Spotify). */
  const installing = ref(false)
  /** Rapport du dernier téléchargement réussi (chemin, version). */
  const installReport = ref<{ path: string; version: string | null } | null>(null)

  const isPlaying = computed(() => state.value?.status === 'playing' || state.value?.status === 'buffering')

  async function load() {
    try {
      state.value = await fetchSpotify()
    } catch {
      // silencieux : rafraîchi par le polling
    }
  }

  async function run(action: () => Promise<SpotifyState>) {
    loading.value = true
    error.value = null
    try {
      state.value = await action()
    } catch (err) {
      error.value = err instanceof Error ? err.message : String(err)
    } finally {
      loading.value = false
    }
  }

  function start() {
    void run(startSpotify)
  }

  function stop() {
    void run(stopSpotify)
  }

  function play(uri?: string) {
    void run(() => spotifyPlay(uri))
  }

  function pause() {
    void run(spotifyPause)
  }

  function next() {
    void run(spotifyNext)
  }

  function prev() {
    void run(spotifyPrev)
  }

  function seek(positionMs: number) {
    void run(() => spotifySeek(positionMs))
  }

  function setVolume(volume: number) {
    void run(() => spotifySetVolume(volume))
  }

  function setShuffle(enabled: boolean) {
    void run(() => spotifySetShuffle(enabled))
  }

  function setRepeat(mode: 'off' | 'context' | 'track') {
    void run(() => spotifySetRepeat(mode))
  }

  function activate() {
    void run(spotifyActivate)
  }

  /** Télécharge Soloist depuis le CDN officiel Spotify (sans root) et
   * met à jour l'état : le serveur met à jour soloist_path dans la
   * configuration et démarre Soloist si la clé d'API est configurée. */
  async function install() {
    installing.value = true
    error.value = null
    try {
      installReport.value = await installSoloist()
      await load()
    } catch (err) {
      error.value = err instanceof Error ? err.message : String(err)
    } finally {
      installing.value = false
    }
  }

  /** Enregistre les paramètres Soloist ; redémarre Soloist s'il tourne.
   * N'envoie QUE les champs Soloist (patch partiel) : le serveur fusionne
   * avec l'état courant. Les champs texte vides deviennent null (sinon
   * Soloist recevrait des options vides) ; la clé d'API vide efface la clé
   * existante, le masque la conserve. */
  async function saveSettings(raw: AppConfig) {
    const patch: Partial<AppConfig> = {
      soloist_device_name: raw.soloist_device_name,
      soloist_path: raw.soloist_path,
      soloist_ws_port: raw.soloist_ws_port,
      soloist_initial_volume: raw.soloist_initial_volume,
      soloist_data_dir: raw.soloist_data_dir || null,
      soloist_cache_dir: raw.soloist_cache_dir || null,
      soloist_audio_device: raw.soloist_audio_device || null,
      soloist_api_key: raw.soloist_api_key || null,
      soloist_cache_size_mb:
        raw.soloist_cache_size_mb === null || raw.soloist_cache_size_mb === ('' as unknown)
          ? null
          : Number(raw.soloist_cache_size_mb) || null,
    }
    loading.value = true
    error.value = null
    try {
      await updateConfig(patch)
      if (state.value?.running) {
        await stopSpotify()
        state.value = await startSpotify()
      }
    } catch (err) {
      error.value = err instanceof Error ? err.message : String(err)
    } finally {
      loading.value = false
    }
  }

  return {
    state,
    loading,
    error,
    installing,
    installReport,
    isPlaying,
    load,
    install,
    start,
    stop,
    play,
    pause,
    next,
    prev,
    seek,
    setVolume,
    setShuffle,
    setRepeat,
    activate,
    saveSettings,
  }
})
