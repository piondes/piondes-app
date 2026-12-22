import { ref } from 'vue'
import { defineStore } from 'pinia'

import {
  addPodcast,
  cancelPodcastDownload,
  clearPodcastQueue,
  deletePodcast,
  deletePodcastDownload,
  downloadPodcastEpisode,
  enqueueEpisode,
  enqueueEpisodeNext,
  enqueuePodcastEpisodes,
  fetchEpisodes,
  fetchPodcastPlayback,
  fetchPodcastDownloads,
  fetchPodcasts,
  fetchPodcastQueue,
  markPodcastEpisode,
  pausePodcast,
  playPodcastEpisode,
  refreshAllPodcasts,
  refreshPodcast,
  removeQueuedEpisode,
  reorderPodcastQueue,
  resumePodcast,
  seekPodcast,
  setPodcastSpeed,
  skipPodcast,
  stopPodcastPlayback,
  updatePodcast,
  type DownloadsStatus,
  type EpisodeMark,
  type EpisodeView,
  type PlaybackStatus,
  type PodcastPatch,
  type PodcastSummary,
  type QueueView,
} from '@/api/client'

/**
 * Podcasts : bibliothèque, épisodes de l'abonnement ouvert, file de
 * lecture, lecture en cours et téléchargements. Les actions
 * rafraîchissent l'état qu'elles modifient — la vue n'a pas à
 * orchestrer les rechargements après chaque clic.
 */
export const usePodcastStore = defineStore('podcast', () => {
  const podcasts = ref<PodcastSummary[]>([])
  /** Épisodes de l'abonnement ouvert (détail). */
  const episodes = ref<EpisodeView[]>([])
  const queue = ref<QueueView[]>([])
  const playback = ref<PlaybackStatus | null>(null)
  const downloads = ref<DownloadsStatus | null>(null)
  const loading = ref(false)
  const error = ref<string | null>(null)

  function message(err: unknown): string {
    return err instanceof Error ? err.message : String(err)
  }

  async function loadLibrary() {
    try {
      podcasts.value = await fetchPodcasts()
    } catch (err) {
      error.value = message(err)
    }
  }

  async function loadEpisodes(podcastId: string) {
    try {
      episodes.value = await fetchEpisodes(podcastId)
    } catch (err) {
      error.value = message(err)
    }
  }

  async function loadQueue() {
    try {
      queue.value = await fetchPodcastQueue()
    } catch (err) {
      error.value = message(err)
    }
  }

  async function loadPlayback() {
    try {
      playback.value = await fetchPodcastPlayback()
    } catch {
      // Silence : le sondage de lecture ne doit pas polluer l'UI.
    }
  }

  async function loadDownloads() {
    try {
      downloads.value = await fetchPodcastDownloads()
    } catch (err) {
      error.value = message(err)
    }
  }

  async function add(url: string) {
    loading.value = true
    error.value = null
    try {
      await addPodcast(url)
      await loadLibrary()
    } catch (err) {
      error.value = message(err)
    } finally {
      loading.value = false
    }
  }

  async function refresh(id: string) {
    loading.value = true
    error.value = null
    try {
      await refreshPodcast(id)
      await Promise.all([loadLibrary(), loadEpisodes(id), loadQueue()])
    } catch (err) {
      error.value = message(err)
    } finally {
      loading.value = false
    }
  }

  async function refreshAll() {
    loading.value = true
    error.value = null
    try {
      await refreshAllPodcasts()
      await Promise.all([loadLibrary(), loadQueue()])
    } catch (err) {
      error.value = message(err)
    } finally {
      loading.value = false
    }
  }

  async function remove(id: string) {
    loading.value = true
    error.value = null
    try {
      await deletePodcast(id)
      await Promise.all([loadLibrary(), loadQueue(), loadDownloads()])
    } catch (err) {
      error.value = message(err)
    } finally {
      loading.value = false
    }
  }

  async function patch(id: string, body: PodcastPatch) {
    error.value = null
    try {
      await updatePodcast(id, body)
      await loadLibrary()
    } catch (err) {
      error.value = message(err)
    }
  }

  async function enqueue(episodeId: string) {
    error.value = null
    try {
      await enqueueEpisode(episodeId)
      await loadQueue()
    } catch (err) {
      error.value = message(err)
    }
  }

  async function enqueueNext(episodeId: string) {
    error.value = null
    try {
      await enqueueEpisodeNext(episodeId)
      await loadQueue()
    } catch (err) {
      error.value = message(err)
    }
  }

  async function enqueueAll(podcastId: string, onlyUnread: boolean) {
    error.value = null
    try {
      await enqueuePodcastEpisodes(podcastId, onlyUnread)
      await loadQueue()
    } catch (err) {
      error.value = message(err)
    }
  }

  async function dequeue(episodeId: string) {
    error.value = null
    try {
      await removeQueuedEpisode(episodeId)
      await loadQueue()
    } catch (err) {
      error.value = message(err)
    }
  }

  async function move(from: number, to: number) {
    error.value = null
    try {
      await reorderPodcastQueue(from, to)
      await loadQueue()
    } catch (err) {
      error.value = message(err)
    }
  }

  async function clearQueue() {
    error.value = null
    try {
      await clearPodcastQueue()
      await loadQueue()
    } catch (err) {
      error.value = message(err)
    }
  }

  async function play(episodeId: string) {
    loading.value = true
    error.value = null
    try {
      playback.value = await playPodcastEpisode(episodeId)
      await loadQueue()
    } catch (err) {
      error.value = message(err)
    } finally {
      loading.value = false
    }
  }

  async function stop() {
    error.value = null
    try {
      playback.value = await stopPodcastPlayback()
      await loadQueue()
    } catch (err) {
      error.value = message(err)
    }
  }

  async function pause() {
    try {
      playback.value = await pausePodcast()
    } catch (err) {
      error.value = message(err)
    }
  }

  async function resume() {
    try {
      playback.value = await resumePodcast()
    } catch (err) {
      error.value = message(err)
    }
  }

  async function seek(position: number) {
    try {
      playback.value = await seekPodcast(position)
    } catch (err) {
      error.value = message(err)
    }
  }

  async function setSpeed(speed: number) {
    try {
      playback.value = await setPodcastSpeed(speed)
    } catch (err) {
      error.value = message(err)
    }
  }

  async function skip(forward: boolean) {
    try {
      playback.value = await skipPodcast(forward)
    } catch (err) {
      error.value = message(err)
    }
  }

  async function mark(episodeId: string, mark: EpisodeMark) {
    error.value = null
    try {
      await markPodcastEpisode(episodeId, mark)
      // L'état de lecture d'un épisode se voit partout.
      await Promise.all([loadLibrary(), loadQueue(), loadPlayback()])
      const openPodcastId = episodes.value[0]?.podcast_id
      if (openPodcastId) {
        await loadEpisodes(openPodcastId)
      }
    } catch (err) {
      error.value = message(err)
    }
  }

  async function download(episodeId: string) {
    error.value = null
    try {
      await downloadPodcastEpisode(episodeId)
      await loadDownloads()
    } catch (err) {
      error.value = message(err)
    }
  }

  async function cancelDownload(episodeId: string) {
    error.value = null
    try {
      await cancelPodcastDownload(episodeId)
      await loadDownloads()
    } catch (err) {
      error.value = message(err)
    }
  }

  async function deleteDownload(episodeId: string) {
    error.value = null
    try {
      await deletePodcastDownload(episodeId)
      await loadDownloads()
    } catch (err) {
      error.value = message(err)
    }
  }

  return {
    podcasts,
    episodes,
    queue,
    playback,
    downloads,
    loading,
    error,
    loadLibrary,
    loadEpisodes,
    loadQueue,
    loadPlayback,
    loadDownloads,
    add,
    refresh,
    refreshAll,
    remove,
    patch,
    enqueue,
    enqueueNext,
    enqueueAll,
    dequeue,
    move,
    clearQueue,
    play,
    stop,
    pause,
    resume,
    seek,
    setSpeed,
    skip,
    mark,
    download,
    cancelDownload,
    deleteDownload,
  }
})
