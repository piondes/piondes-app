<script setup lang="ts">
import { computed, onMounted, onUnmounted, reactive, ref, watch } from 'vue'
import { useI18n } from 'vue-i18n'

import { useSourcesStore } from '@/stores/sources'
import { usePodcastStore } from '@/stores/podcast'
import { updateConfig, type PodcastSummary } from '@/api/client'

const store = usePodcastStore()
const sources = useSourcesStore()
const { t } = useI18n({ useScope: 'global' })

type Screen = 'library' | 'episodes' | 'queue' | 'downloads' | 'settings'
const screen = ref<Screen>('library')
const openPodcast = ref<PodcastSummary | null>(null)

/** Onglet des paramètres globaux : reflet local de la configuration. */
const preferences = reactive({
  podcast_refresh_minutes: 360,
  podcast_playback_mode: 'auto' as 'auto' | 'streaming_first' | 'local_only',
  podcast_speed: 1,
  podcast_skip_seconds: 15,
  podcast_auto_advance: true,
  podcast_auto_queue_order: 'newest_first' as 'newest_first' | 'oldest_first',
  podcast_storage_limit_mb: 0,
  podcast_storage_max_episodes: 0,
})
const preferencesSaved = ref(false)
const preferencesSaving = ref(false)

const addUrl = ref('')
const renaming = ref('')
const confirmingDelete = ref<string | null>(null)

const SPEEDS = [0.5, 0.75, 1, 1.25, 1.5, 1.75, 2, 2.5, 3]

/** Formatage « 3 h 05 » ou « 4:32 » pour durées et positions. */
function fmtTime(seconds: number | null | undefined): string {
  if (seconds == null || !Number.isFinite(seconds)) return '—'
  const total = Math.max(0, Math.round(seconds))
  const h = Math.floor(total / 3600)
  const m = Math.floor((total % 3600) / 60)
  const s = total % 60
  if (h > 0) return `${h} h ${String(m).padStart(2, '0')}`
  return `${m}:${String(s).padStart(2, '0')}`
}

function fmtDate(iso: string | null): string {
  if (!iso) return ''
  return new Date(iso).toLocaleDateString()
}

function fmtBytes(bytes: number): string {
  if (bytes >= 1024 * 1024 * 1024) return `${(bytes / 1024 / 1024 / 1024).toFixed(1)} Gio`
  if (bytes >= 1024 * 1024) return `${(bytes / 1024 / 1024).toFixed(1)} Mio`
  if (bytes >= 1024) return `${Math.round(bytes / 1024)} Kio`
  return `${bytes} o`
}

function openEpisodes(podcast: PodcastSummary) {
  openPodcast.value = podcast
  screen.value = 'episodes'
  void store.loadEpisodes(podcast.id)
}

function backToLibrary() {
  openPodcast.value = null
  screen.value = 'library'
  void store.loadLibrary()
}

async function submitAdd() {
  const url = addUrl.value.trim()
  if (!url) return
  await store.add(url)
  addUrl.value = ''
}

async function submitRefresh(podcast: PodcastSummary) {
  await store.refresh(podcast.id)
  // Recharge le détail si c'est l'abonnement ouvert.
  if (openPodcast.value?.id === podcast.id) {
    openPodcast.value = store.podcasts.find((p) => p.id === podcast.id) ?? podcast
    await store.loadEpisodes(podcast.id)
  }
}

async function startRename(podcast: PodcastSummary) {
  renaming.value = podcast.title_override ?? podcast.title
  confirmingDelete.value = null
}

async function submitRename(podcast: PodcastSummary) {
  const value = renaming.value.trim()
  renaming.value = ''
  await store.patch(podcast.id, { title_override: value })
  await submitRefresh(podcast)
}

async function submitDelete(podcast: PodcastSummary) {
  confirmingDelete.value = null
  await store.remove(podcast.id)
  if (openPodcast.value?.id === podcast.id) backToLibrary()
}

const seekDragging = ref(false)
const seekTarget = ref(0)
const seekValue = computed({
  get: () => (seekDragging.value ? seekTarget.value : store.playback?.position ?? 0),
  set: (value: number) => {
    seekDragging.value = true
    seekTarget.value = value
  },
})
function commitSeek() {
  seekDragging.value = false
  void store.seek(seekTarget.value)
}

/** File : réordonnancement par glisser-déposer, souris comme tactile
 * (pointer events + capture : pas de drag HTML5, inexistant au doigt).
 * La prévisualisation réordonne la copie affichée ; le déplacement
 * réel part au serveur au relâchement (un seul appel). */
type EpisodeOrder = 'newest' | 'oldest'
const EPISODE_ORDER_KEY = 'piondes-podcast-episode-order'
const queueListEl = ref<HTMLUListElement | null>(null)
const dragFromIndex = ref<number | null>(null)
const dragOverIndex = ref<number | null>(null)

/** Ordre d'affichage des épisodes : plus récent en premier par défaut,
 * choix persisté dans le navigateur (préférence de vue). */
const episodeOrder = ref<EpisodeOrder>(
  localStorage.getItem(EPISODE_ORDER_KEY) === 'oldest' ? 'oldest' : 'newest',
)
watch(episodeOrder, (value) => localStorage.setItem(EPISODE_ORDER_KEY, value))
const sortedEpisodes = computed(() =>
  episodeOrder.value === 'oldest' ? [...store.episodes].reverse() : store.episodes,
)

/** File telle qu'affichée : l'entrée tirée suit le doigt. */
const previewQueue = computed(() => {
  const from = dragFromIndex.value
  const over = dragOverIndex.value
  if (from == null || over == null || from === over) return store.queue
  const copy = [...store.queue]
  const item = copy[from]
  if (!item) return store.queue
  copy.splice(from, 1)
  copy.splice(over, 0, item)
  return copy
})

function startDrag(index: number, event: PointerEvent) {
  if (event.pointerType === 'mouse' && event.button !== 0) return
  dragFromIndex.value = index
  dragOverIndex.value = index
  ;(event.currentTarget as HTMLElement).setPointerCapture(event.pointerId)
}

function moveDrag(event: PointerEvent) {
  if (dragFromIndex.value == null) return
  const rows = [...(queueListEl.value?.querySelectorAll('li') ?? [])]
  const first = rows[0]
  const last = rows[rows.length - 1]
  if (!first || !last) return
  const y = event.clientY
  let target = dragFromIndex.value
  if (y <= first.getBoundingClientRect().top) {
    target = 0
  } else if (y >= last.getBoundingClientRect().bottom) {
    target = rows.length - 1
  } else {
    for (let i = 0; i < rows.length; i++) {
      const rect = rows[i]?.getBoundingClientRect()
      if (rect && y >= rect.top && y <= rect.bottom) {
        target = i
        break
      }
    }
  }
  dragOverIndex.value = target
}

function endDrag() {
  const from = dragFromIndex.value
  const to = dragOverIndex.value
  dragFromIndex.value = null
  dragOverIndex.value = null
  if (from != null && to != null && from !== to) {
    void store.move(from, to)
  }
}

async function savePreferences() {
  preferencesSaving.value = true
  try {
    const config = await updateConfig({
      podcast_refresh_minutes: preferences.podcast_refresh_minutes,
      podcast_playback_mode: preferences.podcast_playback_mode,
      podcast_speed: preferences.podcast_speed,
      podcast_skip_seconds: preferences.podcast_skip_seconds,
      podcast_auto_advance: preferences.podcast_auto_advance,
      podcast_auto_queue_order: preferences.podcast_auto_queue_order,
      podcast_storage_limit_mb: preferences.podcast_storage_limit_mb,
      podcast_storage_max_episodes: preferences.podcast_storage_max_episodes,
    })
    sources.config = config
    preferencesSaved.value = true
    setTimeout(() => (preferencesSaved.value = false), 2000)
  } finally {
    preferencesSaving.value = false
  }
}

function applyPreferencesFromConfig() {
  const config = sources.config
  if (!config) return
  preferences.podcast_refresh_minutes = config.podcast_refresh_minutes
  preferences.podcast_playback_mode = config.podcast_playback_mode
  preferences.podcast_speed = config.podcast_speed
  preferences.podcast_skip_seconds = config.podcast_skip_seconds
  preferences.podcast_auto_advance = config.podcast_auto_advance
  preferences.podcast_auto_queue_order = config.podcast_auto_queue_order
  preferences.podcast_storage_limit_mb = config.podcast_storage_limit_mb
  preferences.podcast_storage_max_episodes = config.podcast_storage_max_episodes
}

watch(
  () => sources.config,
  () => applyPreferencesFromConfig(),
  { immediate: false },
)

let playbackTimer: ReturnType<typeof setInterval> | null = null
let downloadsTimer: ReturnType<typeof setInterval> | null = null

onMounted(async () => {
  await sources.load()
  applyPreferencesFromConfig()
  await Promise.all([
    store.loadLibrary(),
    store.loadQueue(),
    store.loadPlayback(),
    store.loadDownloads(),
  ])
  // Position de lecture : sondage léger (l'unique source de vérité
  // reste le serveur — la position avance pendant que l'épisode joue).
  playbackTimer = setInterval(() => void store.loadPlayback(), 2000)
  downloadsTimer = setInterval(() => {
    if (store.downloads?.active.length) void store.loadDownloads()
  }, 2000)
})

onUnmounted(() => {
  if (playbackTimer) clearInterval(playbackTimer)
  if (downloadsTimer) clearInterval(downloadsTimer)
})
</script>

<template>
  <div v-if="store.error" class="mb-4 rounded border border-red-500/50 bg-red-500/10 p-3 text-sm text-red-300">
    {{ store.error }}
  </div>

  <!-- Onglets -->
  <nav class="mb-4 flex flex-wrap gap-2" :aria-label="t('podcast.navigation')">
    <button
      v-for="tab in (['library', 'queue', 'downloads', 'settings'] as Screen[])"
      :key="tab"
      type="button"
      class="rounded border px-3 py-1 text-sm transition"
      :class="screen === tab || (screen === 'episodes' && tab === 'library')
        ? 'border-emerald-500 bg-emerald-500/10 text-emerald-300'
        : 'border-slate-700 bg-slate-900 text-slate-300 hover:border-slate-500'"
      @click="screen = tab; if (tab === 'library') openPodcast = null"
    >
      {{ t(`podcast.tabs.${tab}`) }}
      <span
        v-if="tab === 'queue' && store.queue.length"
        class="ml-1 rounded-full bg-slate-700/60 px-1.5 text-xs"
      >{{ store.queue.length }}</span>
    </button>
  </nav>

  <!-- Écran 1 : bibliothèque -->
  <template v-if="screen === 'library'">
    <section :aria-label="t('podcast.addTitle')">
      <form class="flex flex-wrap items-center gap-2" @submit.prevent="submitAdd">
        <input
          v-model="addUrl"
          type="url"
          :placeholder="t('podcast.addPlaceholder')"
          required
          class="min-w-56 flex-1 rounded border border-slate-700 bg-slate-900 px-3 py-1.5 text-sm text-slate-100 placeholder:text-slate-500 focus:border-emerald-500 focus:outline-none"
        />
        <button
          type="submit"
          class="rounded bg-emerald-600 px-3 py-1.5 text-sm font-medium text-white hover:bg-emerald-500 disabled:opacity-50"
          :disabled="store.loading"
        >
          {{ t('podcast.addButton') }}
        </button>
        <button
          type="button"
          class="rounded border border-slate-700 px-3 py-1.5 text-sm text-slate-300 hover:border-slate-500 disabled:opacity-50"
          :disabled="store.loading"
          @click="store.refreshAll()"
        >
          {{ t('podcast.refreshAll') }}
        </button>
      </form>
      <p class="mt-1 text-xs text-slate-500">{{ t('podcast.addHint') }}</p>
    </section>

    <section v-if="!store.podcasts.length" class="mt-4 rounded-lg border border-slate-800 bg-slate-900 p-6 text-center">
      <p class="text-sm text-slate-400">{{ t('podcast.emptyTitle') }}</p>
      <p class="mt-1 text-sm text-slate-500">{{ t('podcast.emptyHint') }}</p>
    </section>

    <div v-else class="mt-4 grid grid-cols-2 gap-3 sm:grid-cols-3">
      <button
        v-for="podcast in store.podcasts"
        :key="podcast.id"
        type="button"
        class="overflow-hidden rounded-lg border border-slate-800 bg-slate-900 text-left transition hover:border-slate-600"
        @click="openEpisodes(podcast)"
      >
        <img
          v-if="podcast.image_url"
          :src="podcast.image_url"
          alt=""
          loading="lazy"
          class="aspect-square w-full object-cover"
        />
        <div v-else class="flex aspect-square w-full items-center justify-center bg-slate-800 text-3xl">♪</div>
        <div class="p-2">
          <p class="truncate text-sm font-medium text-slate-100">{{ podcast.display_title }}</p>
          <p class="mt-0.5 text-xs text-slate-500">
            {{ t('podcast.episodeCount', { count: podcast.episode_count }) }}
            <span v-if="podcast.unread_count" class="text-emerald-400"> · {{ t('podcast.unreadCount', { count: podcast.unread_count }) }}</span>
          </p>
          <p v-if="podcast.last_error" class="mt-0.5 truncate text-xs text-red-400" :title="podcast.last_error">
            {{ t('podcast.feedError') }}
          </p>
        </div>
      </button>
    </div>
  </template>

  <!-- Écran 2 : détail d'un podcast -->
  <template v-else-if="screen === 'episodes' && openPodcast">
    <section class="mb-4 rounded-lg border border-slate-800 bg-slate-900 p-4">
      <div class="flex items-start gap-3">
        <img
          v-if="openPodcast.image_url"
          :src="openPodcast.image_url"
          alt=""
          class="h-16 w-16 shrink-0 rounded object-cover"
        />
        <div class="min-w-0 flex-1">
          <h2 class="text-base font-medium text-slate-100">{{ openPodcast.display_title }}</h2>
          <p class="mt-1 line-clamp-2 text-xs text-slate-400">{{ openPodcast.description }}</p>
        </div>
      </div>
      <div class="mt-3 flex flex-wrap gap-2">
        <button type="button" class="rounded border border-slate-700 px-3 py-1 text-sm text-slate-300 hover:border-slate-500 disabled:opacity-50" :disabled="store.loading" @click="submitRefresh(openPodcast)">
          {{ t('podcast.refresh') }}
        </button>
        <button type="button" class="rounded border border-slate-700 px-3 py-1 text-sm text-slate-300 hover:border-slate-500" @click="store.enqueueAll(openPodcast.id, true)">
          {{ t('podcast.enqueueUnread') }}
        </button>
        <button type="button" class="rounded border border-slate-700 px-3 py-1 text-sm text-slate-300 hover:border-slate-500" @click="store.enqueueAll(openPodcast.id, false)">
          {{ t('podcast.enqueueAll') }}
        </button>
        <button type="button" class="rounded border border-slate-700 px-3 py-1 text-sm text-slate-300 hover:border-slate-500" @click="startRename(openPodcast)">
          {{ t('common.edit') }}
        </button>
        <button type="button" class="rounded border border-red-500/50 px-3 py-1 text-sm text-red-300 hover:bg-red-500/10" @click="confirmingDelete = openPodcast.id">
          {{ t('common.delete') }}
        </button>
      </div>
      <!-- Renommage -->
      <form v-if="renaming !== ''" class="mt-3 flex gap-2" @submit.prevent="submitRename(openPodcast)">
        <input
          id="podcast-rename"
          v-model="renaming"
          type="text"
          :placeholder="t('podcast.renamePlaceholder')"
          class="min-w-40 flex-1 rounded border border-slate-700 bg-slate-900 px-3 py-1 text-sm text-slate-100 focus:border-emerald-500 focus:outline-none"
        />
        <button type="submit" class="rounded bg-emerald-600 px-3 py-1 text-sm text-white hover:bg-emerald-500">
          {{ t('common.save') }}
        </button>
        <button type="button" class="rounded border border-slate-700 px-3 py-1 text-sm text-slate-400" @click="renaming = ''">
          {{ t('common.cancel') }}
        </button>
      </form>
      <!-- Options de l'abonnement -->
      <div class="mt-3 flex flex-wrap gap-4 text-sm">
        <label class="flex items-center gap-2 text-slate-300">
          <input v-model="openPodcast.auto_queue" type="checkbox" class="accent-emerald-500" @change="store.patch(openPodcast.id, { auto_queue: openPodcast.auto_queue })" />
          {{ t('podcast.autoQueue') }}
        </label>
        <label class="flex items-center gap-2 text-slate-300">
          <input v-model="openPodcast.auto_download" type="checkbox" class="accent-emerald-500" @change="store.patch(openPodcast.id, { auto_download: openPodcast.auto_download })" />
          {{ t('podcast.autoDownload') }}
        </label>
        <label class="flex items-center gap-2 text-slate-300">
          <input v-model="openPodcast.enabled" type="checkbox" class="accent-emerald-500" @change="store.patch(openPodcast.id, { enabled: openPodcast.enabled })" />
          {{ t('podcast.enabled') }}
        </label>
      </div>
      <!-- Confirmation de suppression -->
      <div v-if="confirmingDelete === openPodcast.id" class="mt-3 rounded border border-red-500/50 bg-red-500/10 p-3 text-sm">
        <p class="text-red-300">{{ t('podcast.deleteConfirm') }}</p>
        <div class="mt-2 flex gap-2">
          <button type="button" class="rounded bg-red-600 px-3 py-1 text-sm text-white hover:bg-red-500" @click="submitDelete(openPodcast)">
            {{ t('common.delete') }}
          </button>
          <button type="button" class="rounded border border-slate-700 px-3 py-1 text-sm text-slate-300" @click="confirmingDelete = null">
            {{ t('common.cancel') }}
          </button>
        </div>
      </div>
    </section>

    <!-- Épisodes, du plus récent au plus ancien -->
    <ul class="divide-y divide-slate-800 overflow-hidden rounded-lg border border-slate-800">
      <li v-for="episode in sortedEpisodes" :key="episode.id" class="bg-slate-900 px-3 py-2.5 sm:px-4">
        <!-- Mobile : les boutons passent sous le titre (ils écrasaient
             le titre sur petit écran) ; sm+ ils reviennent à droite. -->
        <div class="flex flex-col gap-1.5 sm:flex-row sm:items-start sm:justify-between sm:gap-2">
          <div class="min-w-0">
            <p class="truncate text-sm text-slate-100" :class="{ 'text-slate-500': episode.playback_state === 'finished' }">
              {{ episode.title }}
            </p>
            <p class="mt-0.5 flex flex-wrap items-center gap-x-2 text-xs text-slate-500">
              <span v-if="episode.pub_date">{{ fmtDate(episode.pub_date) }}</span>
              <span v-if="episode.duration">· {{ fmtTime(episode.duration) }}</span>
              <span
                v-if="episode.playback_state === 'in_progress'"
                class="text-amber-400"
              >· {{ t('podcast.stateInProgress') }} ({{ fmtTime(episode.position) }})</span>
              <span v-else-if="episode.playback_state === 'finished'" class="text-slate-600">· {{ t('podcast.stateFinished') }}</span>
              <span v-if="episode.downloaded" class="text-emerald-400">· {{ t('podcast.downloaded') }}</span>
            </p>
          </div>
          <div class="flex flex-wrap items-center gap-1 sm:shrink-0 sm:justify-end">
            <button
              type="button"
              class="rounded bg-slate-800 px-2 py-1 text-xs text-slate-100 hover:bg-slate-700"
              :title="t('podcast.playNow')"
              @click="store.play(episode.id)"
            >▶</button>
            <button
              type="button"
              class="rounded bg-slate-800 px-2 py-1 text-xs text-slate-100 hover:bg-slate-700"
              :title="t('podcast.enqueue')"
              @click="store.enqueue(episode.id)"
            >{{ t('podcast.enqueueShort') }}</button>
            <button
              type="button"
              class="rounded bg-slate-800 px-2 py-1 text-xs text-slate-100 hover:bg-slate-700"
              :title="t('podcast.enqueueNext')"
              @click="store.enqueueNext(episode.id)"
            >{{ t('podcast.nextShort') }}</button>
            <button
              v-if="!episode.downloaded"
              type="button"
              class="rounded bg-slate-800 px-2 py-1 text-xs text-slate-100 hover:bg-slate-700"
              :title="t('podcast.download')"
              @click="store.download(episode.id)"
            >⤓</button>
            <button
              type="button"
              class="rounded px-1.5 py-1 text-xs"
              :class="episode.playback_state === 'finished' ? 'text-slate-500 hover:text-slate-300' : 'text-slate-500 hover:text-emerald-300'"
              :title="episode.playback_state === 'finished' ? t('podcast.markUnread') : t('podcast.markRead')"
              @click="store.mark(episode.id, episode.playback_state === 'finished' ? 'unread' : 'read')"
            >✓</button>
          </div>
        </div>
        <details v-if="episode.description" class="mt-1">
          <summary class="cursor-pointer text-xs text-slate-500 hover:text-slate-400">{{ t('podcast.description') }}</summary>
          <!-- Description du flux : HTML de l'auteur, rendu tel quel. -->
          <p class="mt-1 max-w-none text-xs text-slate-400" v-html="episode.description"></p>
        </details>
      </li>
    </ul>
  </template>

  <!-- Écran 3 : file de lecture -->
  <template v-else-if="screen === 'queue'">
    <div class="mb-3 flex items-center justify-between">
      <h2 class="text-sm text-slate-400">{{ t('podcast.queueCount', { count: store.queue.length }) }}</h2>
      <button
        v-if="store.queue.length"
        type="button"
        class="rounded border border-slate-700 px-3 py-1 text-sm text-slate-400 hover:border-red-400/50 hover:text-red-300"
        @click="store.clearQueue()"
      >
        {{ t('podcast.clearQueue') }}
      </button>
    </div>
    <p v-if="!store.queue.length" class="rounded-lg border border-slate-800 bg-slate-900 p-6 text-center text-sm text-slate-500">
      {{ t('podcast.queueEmpty') }}
    </p>
    <ul v-else ref="queueListEl" class="divide-y divide-slate-800 overflow-hidden rounded-lg border border-slate-800">
      <li
        v-for="(entry, index) in previewQueue"
        :key="entry.id"
        class="flex items-center gap-2 bg-slate-900 px-2 py-2 sm:px-3"
        :class="{
          'bg-emerald-500/10': entry.current,
          'bg-slate-800 ring-1 ring-emerald-500/50': dragFromIndex != null && dragOverIndex === index,
        }"
      >
        <!-- Poignée : glisser au doigt comme à la souris (pointer events) ;
             touch-none empêche le scroll de la page pendant le drag. -->
        <span
          class="flex h-6 w-5 shrink-0 cursor-grab touch-none items-center justify-center text-slate-500 active:cursor-grabbing"
          :aria-label="t('podcast.dragHint')"
          :title="t('podcast.dragHint')"
          @pointerdown="startDrag(index, $event)"
          @pointermove="moveDrag"
          @pointerup="endDrag"
          @pointercancel="endDrag"
        >&#9776;</span>
        <div class="min-w-0 flex-1">
          <p class="truncate text-sm" :class="entry.current ? 'text-emerald-300' : 'text-slate-100'">{{ entry.title }}</p>
          <p class="truncate text-xs text-slate-500">{{ entry.podcast_title }}</p>
        </div>
        <div class="flex shrink-0 items-center gap-1">
          <button type="button" class="rounded px-1 text-slate-500 hover:text-slate-200 disabled:opacity-30" :disabled="index === 0" :title="t('podcast.moveUp')" @click="store.move(index, index - 1)">↑</button>
          <button type="button" class="rounded px-1 text-slate-500 hover:text-slate-200 disabled:opacity-30" :disabled="index === store.queue.length - 1" :title="t('podcast.moveDown')" @click="store.move(index, index + 1)">↓</button>
          <button v-if="!entry.current" type="button" class="rounded bg-slate-800 px-2 py-1 text-xs text-slate-100 hover:bg-slate-700" :title="t('podcast.playNow')" @click="store.play(entry.id)">▶</button>
          <span v-else class="text-xs text-emerald-400">{{ t('common.playing') }}</span>
          <button type="button" class="rounded px-1.5 py-1 text-xs text-slate-500 hover:text-red-300" :title="t('podcast.removeFromQueue')" @click="store.dequeue(entry.id)">×</button>
        </div>
      </li>
    </ul>
  </template>

  <!-- Écran 4 : téléchargements -->
  <template v-else-if="screen === 'downloads'">
    <section v-if="store.downloads?.storage" class="mb-4 rounded-lg border border-slate-800 bg-slate-900 p-4 text-sm">
      <p class="text-slate-400">
        {{ t('podcast.storageUsed', { used: fmtBytes(store.downloads.storage.used_bytes) }) }}
        <span v-if="store.downloads.storage.limit_mb > 0"> / {{ store.downloads.storage.limit_mb }} Mio</span>
        <span v-else> · {{ t('podcast.storageUnlimited') }}</span>
      </p>
      <p class="mt-1 truncate text-xs text-slate-500" :title="store.downloads.storage.dir">{{ store.downloads.storage.dir }}</p>
    </section>

    <h2 v-if="store.downloads?.active.length" class="mb-2 text-sm text-slate-400">{{ t('podcast.downloading') }}</h2>
    <ul v-if="store.downloads?.active.length" class="mb-4 space-y-2">
      <li v-for="active in store.downloads.active" :key="active.episode_id" class="rounded-lg border border-slate-800 bg-slate-900 p-3">
        <div class="flex items-center justify-between gap-2">
          <p class="min-w-0 truncate text-sm text-slate-200">
            {{ store.queue.find((entry) => entry.id === active.episode_id)?.title
              ?? store.downloads?.completed.find((c) => c.episode_id === active.episode_id)?.episode?.title
              ?? active.episode_id }}
          </p>
          <button type="button" class="shrink-0 rounded border border-slate-700 px-2 py-0.5 text-xs text-slate-300 hover:border-red-400/50 hover:text-red-300" @click="store.cancelDownload(active.episode_id)">
            {{ t('podcast.cancelDownload') }}
          </button>
        </div>
        <div class="mt-2 h-1.5 overflow-hidden rounded bg-slate-800">
          <div
            class="h-full bg-emerald-500 transition-all"
            :style="{ width: active.total ? `${Math.min(100, (active.bytes / active.total) * 100)}%` : '0%' }"
          ></div>
        </div>
        <p class="mt-1 text-xs text-slate-500">
          {{ fmtBytes(active.bytes) }}<template v-if="active.total"> / {{ fmtBytes(active.total) }}</template>
        </p>
      </li>
    </ul>

    <h2 v-if="store.downloads?.completed.length" class="mb-2 text-sm text-slate-400">{{ t('podcast.downloadedTitle') }}</h2>
    <ul v-if="store.downloads?.completed.length" class="divide-y divide-slate-800 overflow-hidden rounded-lg border border-slate-800">
      <li v-for="completed in store.downloads.completed" :key="completed.episode_id" class="bg-slate-900 px-3 py-2 sm:px-4">
        <!-- Même gabarit que la liste des épisodes : les boutons
             passent sous le titre sur mobile. -->
        <div class="flex flex-col gap-1.5 sm:flex-row sm:items-center sm:justify-between sm:gap-2">
          <div class="min-w-0">
            <p class="truncate text-sm text-slate-100">{{ completed.episode?.title ?? completed.episode_id }}</p>
            <p class="text-xs text-slate-500">
              {{ fmtBytes(completed.bytes) }} · {{ fmtDate(completed.downloaded_at) }}
              <span v-if="completed.episode" class="text-slate-600">· {{ completed.episode.podcast_title }}</span>
            </p>
          </div>
          <div class="flex flex-wrap items-center gap-1 sm:shrink-0 sm:justify-end">
            <button
              type="button"
              class="rounded bg-slate-800 px-2 py-1 text-xs text-slate-100 hover:bg-slate-700"
              :title="t('podcast.playNow')"
              @click="store.play(completed.episode_id)"
            >▶</button>
            <button
              type="button"
              class="rounded bg-slate-800 px-2 py-1 text-xs text-slate-100 hover:bg-slate-700"
              :title="t('podcast.enqueue')"
              @click="store.enqueue(completed.episode_id)"
            >{{ t('podcast.enqueueShort') }}</button>
            <button
              type="button"
              class="rounded bg-slate-800 px-2 py-1 text-xs text-slate-100 hover:bg-slate-700"
              :title="t('podcast.enqueueNext')"
              @click="store.enqueueNext(completed.episode_id)"
            >{{ t('podcast.nextShort') }}</button>
            <button type="button" class="rounded px-1.5 py-1 text-xs text-slate-500 hover:text-red-300" :title="t('podcast.deleteDownload')" @click="store.deleteDownload(completed.episode_id)">
              ×
            </button>
          </div>
        </div>
      </li>
    </ul>
    <p v-else-if="!store.downloads?.active.length" class="rounded-lg border border-slate-800 bg-slate-900 p-6 text-center text-sm text-slate-500">
      {{ t('podcast.noDownloads') }}
    </p>
  </template>

  <!-- Écran 5 : paramètres -->
  <template v-else-if="screen === 'settings'">
    <section class="space-y-4 rounded-lg border border-slate-800 bg-slate-900 p-4">
      <div>
        <label for="pref-refresh" class="text-sm text-slate-300">{{ t('podcast.settings.refresh') }}</label>
        <input
          id="pref-refresh"
          v-model.number="preferences.podcast_refresh_minutes"
          type="number" min="0" step="30"
          class="mt-1 w-32 rounded border border-slate-700 bg-slate-900 px-3 py-1.5 text-sm text-slate-100 focus:border-emerald-500 focus:outline-none"
        />
        <p class="mt-0.5 text-xs text-slate-500">{{ t('podcast.settings.refreshHint') }}</p>
      </div>
      <div>
        <label for="pref-mode" class="text-sm text-slate-300">{{ t('podcast.settings.mode') }}</label>
        <select
          id="pref-mode"
          v-model="preferences.podcast_playback_mode"
          class="mt-1 block w-full max-w-xs rounded border border-slate-700 bg-slate-900 px-3 py-1.5 text-sm text-slate-100 focus:border-emerald-500 focus:outline-none"
        >
          <option value="auto">{{ t('podcast.settings.modeAuto') }}</option>
          <option value="streaming_first">{{ t('podcast.settings.modeStreaming') }}</option>
          <option value="local_only">{{ t('podcast.settings.modeLocal') }}</option>
        </select>
      </div>
      <div class="flex flex-wrap gap-4">
        <div>
          <label for="pref-speed" class="text-sm text-slate-300">{{ t('podcast.settings.speed') }}</label>
          <select
            id="pref-speed"
            v-model.number="preferences.podcast_speed"
            class="mt-1 block rounded border border-slate-700 bg-slate-900 px-3 py-1.5 text-sm text-slate-100 focus:border-emerald-500 focus:outline-none"
          >
            <option v-for="speed in SPEEDS" :key="speed" :value="speed">{{ speed }}×</option>
          </select>
        </div>
        <div>
          <label for="pref-skip" class="text-sm text-slate-300">{{ t('podcast.settings.skip') }}</label>
          <input
            id="pref-skip"
            v-model.number="preferences.podcast_skip_seconds"
            type="number" min="5" max="120" step="5"
            class="mt-1 w-24 rounded border border-slate-700 bg-slate-900 px-3 py-1.5 text-sm text-slate-100 focus:border-emerald-500 focus:outline-none"
          />
        </div>
      </div>
      <div class="flex flex-wrap gap-4">
        <div>
          <label for="pref-limit" class="text-sm text-slate-300">{{ t('podcast.settings.limit') }}</label>
          <input
            id="pref-limit"
            v-model.number="preferences.podcast_storage_limit_mb"
            type="number" min="0" step="256"
            class="mt-1 w-32 rounded border border-slate-700 bg-slate-900 px-3 py-1.5 text-sm text-slate-100 focus:border-emerald-500 focus:outline-none"
          />
          <p class="mt-0.5 text-xs text-slate-500">{{ t('podcast.settings.limitHint') }}</p>
        </div>
        <div>
          <label for="pref-max" class="text-sm text-slate-300">{{ t('podcast.settings.maxEpisodes') }}</label>
          <input
            id="pref-max"
            v-model.number="preferences.podcast_storage_max_episodes"
            type="number" min="0" step="10"
            class="mt-1 w-32 rounded border border-slate-700 bg-slate-900 px-3 py-1.5 text-sm text-slate-100 focus:border-emerald-500 focus:outline-none"
          />
        </div>
      </div>
      <label class="flex items-center gap-2 text-sm text-slate-300">
        <input v-model="preferences.podcast_auto_advance" type="checkbox" class="accent-emerald-500" />
        {{ t('podcast.settings.autoAdvance') }}
      </label>
      <div>
        <label for="pref-order" class="text-sm text-slate-300">{{ t('podcast.settings.queueOrder') }}</label>
        <select
          id="pref-order"
          v-model="preferences.podcast_auto_queue_order"
          class="mt-1 block w-full max-w-xs rounded border border-slate-700 bg-slate-900 px-3 py-1.5 text-sm text-slate-100 focus:border-emerald-500 focus:outline-none"
        >
          <option value="newest_first">{{ t('podcast.settings.orderNewest') }}</option>
          <option value="oldest_first">{{ t('podcast.settings.orderOldest') }}</option>
        </select>
      </div>
      <div>
        <label for="pref-episode-order" class="text-sm text-slate-300">{{ t('podcast.settings.episodeOrder') }}</label>
        <select
          id="pref-episode-order"
          v-model="episodeOrder"
          class="mt-1 block w-full max-w-xs rounded border border-slate-700 bg-slate-900 px-3 py-1.5 text-sm text-slate-100 focus:border-emerald-500 focus:outline-none"
        >
          <option value="newest">{{ t('podcast.settings.episodeOrderNewest') }}</option>
          <option value="oldest">{{ t('podcast.settings.episodeOrderOldest') }}</option>
        </select>
        <p class="mt-0.5 text-xs text-slate-500">{{ t('podcast.settings.episodeOrderHint') }}</p>
      </div>
      <div class="flex items-center gap-3">
        <button
          type="button"
          class="rounded bg-emerald-600 px-4 py-1.5 text-sm font-medium text-white hover:bg-emerald-500 disabled:opacity-50"
          :disabled="preferencesSaving"
          @click="savePreferences"
        >
          {{ t('common.save') }}
        </button>
        <span v-if="preferencesSaved" class="text-sm text-emerald-400">{{ t('podcast.settings.saved') }}</span>
      </div>
    </section>
  </template>

  <!-- Barre de lecture : visible sur tous les écrans dès qu'un épisode joue -->
  <!-- Barre de lecture : épinglée en bas d'écran (ordinateur comme
       mobile), toujours accessible quel que soit l'onglet. Un espaceur
       réserve la hauteur pour ne pas masquer la fin des listes. -->
  <div v-if="store.playback?.episode" class="h-36 sm:h-32" aria-hidden="true"></div>
  <section
    v-if="store.playback?.episode"
    :aria-label="t('podcast.nowPlaying')"
    class="fixed inset-x-0 bottom-0 z-40 border-t border-emerald-500/50 bg-slate-950/95 backdrop-blur"
  >
    <div class="mx-auto max-w-3xl px-4 py-3 sm:px-4">
      <div class="rounded-lg border border-emerald-500/50 bg-emerald-500/10 p-3 sm:p-4">
    <div class="flex items-center justify-between gap-2">
      <div class="min-w-0">
        <p class="truncate text-base font-medium text-emerald-200">{{ store.playback.episode.title }}</p>
        <p class="mt-0.5 truncate text-xs text-slate-400">
          {{ store.playback.episode.podcast_title }}
          <span v-if="store.playback.episode.downloaded" class="text-emerald-400"> · {{ t('podcast.downloaded') }}</span>
        </p>
      </div>
      <div class="flex shrink-0 items-center gap-1">
        <button type="button" class="rounded px-2 py-1 text-slate-300 hover:text-emerald-300" :title="t('podcast.skipBack', { seconds: sources.config?.podcast_skip_seconds ?? 15 })" @click="store.skip(false)">«</button>
        <button
          type="button"
          class="rounded bg-emerald-600 px-3 py-1.5 text-sm font-medium text-white hover:bg-emerald-500"
          @click="store.playback.paused ? store.resume() : store.pause()"
        >
          {{ store.playback.paused ? '▶' : '❚❚' }}
        </button>
        <button type="button" class="rounded px-2 py-1 text-slate-300 hover:text-emerald-300" :title="t('podcast.skipForward', { seconds: sources.config?.podcast_skip_seconds ?? 15 })" @click="store.skip(true)">»</button>
        <button type="button" class="rounded px-2 py-1 text-xs text-slate-400 hover:text-red-300" :title="t('common.stopPlayback')" @click="store.stop()">■</button>
      </div>
    </div>
    <div class="mt-3 flex items-center gap-2">
      <span class="w-12 shrink-0 text-right text-xs tabular-nums text-slate-400">{{ fmtTime(store.playback.position) }}</span>
      <input
        v-model.number="seekValue"
        type="range"
        min="0"
        :max="Math.max(1, store.playback.duration ?? 1)"
        step="1"
        class="min-w-0 flex-1 accent-emerald-500"
        :aria-label="t('podcast.seek')"
        @pointerdown="seekDragging = true"
        @pointerup="commitSeek"
        @pointercancel="seekDragging = false"
        @keyup.enter="commitSeek"
      >
      <span class="w-12 shrink-0 text-xs tabular-nums text-slate-400">{{ fmtTime(store.playback.duration) }}</span>
    </div>
    <div class="mt-2 flex items-center justify-end gap-2">
      <label for="playback-speed" class="text-xs text-slate-400">{{ t('podcast.speed') }}</label>
      <select
        id="playback-speed"
        :value="store.playback.speed"
        class="rounded border border-slate-700 bg-slate-900 px-2 py-0.5 text-xs text-slate-200 focus:border-emerald-500 focus:outline-none"
        @change="store.setSpeed(Number(($event.target as HTMLSelectElement).value))"
      >
        <option v-for="speed in SPEEDS" :key="speed" :value="speed">{{ speed }}×</option>
      </select>
    </div>
      </div>
    </div>
  </section>
</template>
