<script setup lang="ts">
import { computed, onMounted, onUnmounted, ref } from 'vue'
import { useI18n } from 'vue-i18n'

import type { AppConfig } from '@/api/client'
import { useSpotifyStore } from '@/stores/spotify'
import { useSourcesStore } from '@/stores/sources'

const spotify = useSpotifyStore()
const sources = useSourcesStore()
const { t } = useI18n({ useScope: 'global' })

const settings = ref<AppConfig | null>(null)
const settingsOpen = ref(false)
let pollTimer: ReturnType<typeof setInterval> | null = null
let tickTimer: ReturnType<typeof setInterval> | null = null
const now = ref(Date.now())

// Copie locale de la configuration pour le formulaire de réglages.
// Toujours recharger la configuration du serveur avant d'ouvrir le
// formulaire : il doit montrer les valeurs réellement enregistrées.
async function openSettings() {
  await sources.load()
  settings.value = sources.config ? { ...sources.config } : null
  settingsOpen.value = true
}

// Après enregistrement, rafraîchit la configuration partagée depuis le
// serveur (clé d'API masquée, valeurs fusionnées) et met à jour le
// formulaire : une sauvegarde suivante repart de valeurs à jour.
async function saveSettings() {
  if (!settings.value) return
  await spotify.saveSettings(settings.value)
  await sources.load()
  settings.value = sources.config ? { ...sources.config } : null
  settingsOpen.value = false
}

onMounted(async () => {
  await spotify.load()
  void sources.resync()
  pollTimer = setInterval(() => void spotify.load(), 2000)
  tickTimer = setInterval(() => (now.value = Date.now()), 500)
})

onUnmounted(() => {
  if (pollTimer) clearInterval(pollTimer)
  if (tickTimer) clearInterval(tickTimer)
})

/** Position interpolée entre les mises à jour (toutes les 2 s côté serveur). */
const positionMs = computed(() => {
  const state = spotify.state
  if (!state?.track || state.position_ms === null) return null
  const playing = state.status === 'playing' || state.status === 'buffering'
  if (!playing || !state.position_timestamp_ms || !state.position_speed) return state.position_ms
  const elapsed = Math.max(0, now.value - state.position_timestamp_ms)
  return state.position_ms + elapsed * state.position_speed
})

const progressPercent = computed(() => {
  if (positionMs.value === null || !spotify.state?.track?.duration_ms) return 0
  return Math.min(100, (positionMs.value / spotify.state.track.duration_ms) * 100)
})

const isLastRepeat = computed(() => spotify.state?.repeat === 'track')

/** Statut de la source Spotify dans la liste générale (rafraîchi par le
 * WebSocket) : pilote la bannière de téléchargement de Soloist. */
const sourceStatus = computed(() => sources.statuses.find((status) => status.kind === 'spotify'))
const soloistMissing = computed(() => sourceStatus.value?.code === 'soloist_not_installed')
const soloistExpired = computed(() => sourceStatus.value?.code === 'soloist_expired')

/** Télécharge Soloist puis rafraîchit sources et état : la bannière
 * disparaît dès que le binaire est en place. */
async function onInstallSoloist() {
  await spotify.install()
  await sources.resync()
}

function formatTime(ms: number): string {
  const totalSeconds = Math.floor(ms / 1000)
  const minutes = Math.floor(totalSeconds / 60)
  const seconds = totalSeconds % 60
  return `${minutes}:${seconds.toString().padStart(2, '0')}`
}

function onSeek(event: Event) {
  const target = event.target as HTMLInputElement
  const duration = spotify.state?.track?.duration_ms
  if (duration) spotify.seek(Math.round((Number(target.value) / 100) * duration))
}
</script>

<template>
  <div v-if="spotify.error" class="mb-4 rounded border border-red-500/50 bg-red-500/10 p-3 text-sm text-red-300">
    {{ spotify.error }}
  </div>

  <!-- Soloist absent ou expiré : téléchargement sans root depuis le CDN
       officiel Spotify (les termes interdisent de l'embarquer dans
       l'image ; les builds expirent 90 jours après construction). -->
  <div
    v-if="!spotify.installing && (soloistMissing || soloistExpired)"
    class="mb-4 rounded-lg border p-4"
    :class="soloistExpired ? 'border-amber-500/50 bg-amber-500/10' : 'border-sky-500/50 bg-sky-500/10'"
  >
    <p class="text-sm font-medium" :class="soloistExpired ? 'text-amber-300' : 'text-sky-300'">
      {{ soloistExpired ? t('spotify.soloistExpiredTitle') : t('spotify.soloistMissingTitle') }}
    </p>
    <p class="mt-1 text-sm text-slate-300">
      {{ soloistExpired ? t('spotify.soloistExpiredText') : t('spotify.soloistMissingText') }}
    </p>
    <button
      type="button"
      class="mt-3 rounded bg-emerald-600 px-3 py-1.5 text-sm font-medium text-white hover:bg-emerald-500 disabled:opacity-50"
      @click="onInstallSoloist"
    >
      {{ soloistExpired ? t('spotify.soloistRedownload') : t('spotify.soloistDownload') }}
    </button>
  </div>

  <!-- Téléchargement en cours : le téléversement prend quelques secondes. -->
  <div
    v-if="spotify.installing"
    class="mb-4 flex items-center gap-3 rounded-lg border border-sky-500/50 bg-sky-500/10 p-4 text-sm text-sky-300"
  >
    <svg class="h-4 w-4 animate-spin" viewBox="0 0 24 24" fill="none" aria-hidden="true">
      <circle class="opacity-25" cx="12" cy="12" r="10" stroke="currentColor" stroke-width="4" />
      <path class="opacity-75" fill="currentColor" d="M4 12a8 8 0 018-8v4a4 4 0 00-4 4H4z" />
    </svg>
    {{ t('spotify.soloistInstalling') }}
  </div>

  <!-- Installation réussie : chemin et version du binaire en place. -->
  <div
    v-if="!spotify.installing && spotify.installReport"
    class="mb-4 rounded-lg border border-emerald-500/50 bg-emerald-500/10 p-4 text-sm text-emerald-300"
  >
    {{ t('spotify.soloistInstalled', { path: spotify.installReport.path }) }}
  </div>

  <!-- État de la source -->
  <section :aria-label="t('spotify.statusAria')" class="rounded-lg border border-slate-800 bg-slate-900 p-4">
    <div class="flex flex-wrap items-center gap-3">
      <button
        v-if="!spotify.state?.running"
        type="button"
        class="rounded bg-emerald-600 px-3 py-1 text-sm font-medium text-white hover:bg-emerald-500 disabled:opacity-50"
        :disabled="spotify.loading"
        @click="spotify.start()"
      >
        {{ t('spotify.startSoloist') }}
      </button>
      <button
        v-else
        type="button"
        class="rounded border border-slate-600 px-3 py-1 text-sm text-slate-200 hover:border-slate-400 disabled:opacity-50"
        :disabled="spotify.loading"
        @click="spotify.stop()"
      >
        {{ t('spotify.stopSoloist') }}
      </button>
      <span class="ml-auto text-sm">
        <template v-if="!spotify.state?.running">
          <span class="text-slate-500">{{ t('spotify.stopped') }}</span>
        </template>
        <template v-else-if="!spotify.state.logged_in">
          <span class="text-amber-400">{{ t('spotify.notLoggedIn', { device: spotify.state.device_name ?? 'PiOndes' }) }}</span>
        </template>
        <template v-else-if="!spotify.state.is_active">
          <span class="text-slate-400">{{ t('spotify.connectedWaiting') }}
            <button type="button" class="underline hover:text-slate-100" @click="spotify.activate()">
              {{ t('spotify.activate') }}
            </button>
          </span>
        </template>
        <template v-else>
          <span class="text-emerald-400">{{ t('spotify.activeDevice') }}</span>
        </template>
      </span>
    </div>
  </section>

  <!-- Lecture en cours -->
  <section v-if="spotify.state?.track" :aria-label="t('spotify.nowPlaying')" class="mt-4 rounded-lg border border-emerald-500/50 bg-emerald-500/10 p-4">
    <div class="flex gap-4">
      <img
        v-if="spotify.state.track.cover_url"
        :src="spotify.state.track.cover_url"
        alt=""
        class="h-24 w-24 shrink-0 rounded object-cover"
      >
      <div class="min-w-0 flex-1">
        <h2 class="truncate text-base font-medium text-emerald-200">
          {{ spotify.state.track.name ?? t('spotify.unknownTrack') }}
        </h2>
        <p class="mt-1 truncate text-sm text-slate-300">
          {{ spotify.state.track.artists.join(', ') }}
        </p>
        <p v-if="spotify.state.track.album || spotify.state.context_name" class="mt-0.5 truncate text-xs text-slate-400">
          {{ spotify.state.track.album ?? spotify.state.context_name }}
        </p>
        <div v-if="spotify.state.track.duration_ms" class="mt-3">
          <input
            type="range"
            min="0"
            max="100"
            step="0.1"
            :value="progressPercent"
            :aria-label="t('spotify.seekAria')"
            class="w-full accent-emerald-500"
            @input="onSeek"
          >
          <div class="flex justify-between text-xs tabular-nums text-slate-400">
            <span>{{ formatTime(positionMs ?? 0) }}</span>
            <span>{{ formatTime(spotify.state.track.duration_ms) }}</span>
          </div>
        </div>
      </div>
    </div>

    <!-- Commandes -->
    <div class="mt-4 flex flex-wrap items-center justify-between gap-3">
      <div class="flex items-center gap-2">
        <button
          type="button"
          class="rounded-full bg-slate-800 px-3 py-1.5 text-sm text-slate-100 hover:bg-slate-700"
          :disabled="spotify.loading"
          @click="spotify.prev()"
        >
          {{ t('spotify.prev') }}
        </button>
        <button
          type="button"
          class="rounded-full bg-emerald-600 px-4 py-1.5 text-sm text-white hover:bg-emerald-500 disabled:opacity-50"
          :disabled="spotify.loading || !spotify.state.logged_in"
          @click="spotify.isPlaying ? spotify.pause() : spotify.play()"
        >
          {{ spotify.isPlaying ? t('spotify.pause') : t('spotify.play') }}
        </button>
        <button
          type="button"
          class="rounded-full bg-slate-800 px-3 py-1.5 text-sm text-slate-100 hover:bg-slate-700"
          :disabled="spotify.loading"
          @click="spotify.next()"
        >
          {{ t('spotify.next') }}
        </button>
      </div>
      <div class="flex items-center gap-2 text-sm">
        <button
          type="button"
          class="rounded px-2 py-1"
          :class="spotify.state.shuffle ? 'bg-emerald-500/20 text-emerald-300' : 'text-slate-500 hover:text-slate-300'"
          :disabled="spotify.loading"
          @click="spotify.setShuffle(!spotify.state.shuffle)"
        >
          {{ t('spotify.shuffle') }}
        </button>
        <button
          type="button"
          class="rounded px-2 py-1"
          :class="spotify.state.repeat !== 'off' ? 'bg-emerald-500/20 text-emerald-300' : 'text-slate-500 hover:text-slate-300'"
          :disabled="spotify.loading"
          :title="isLastRepeat ? t('spotify.repeatTrackTitle') : t('spotify.repeatContextTitle')"
          @click="spotify.setRepeat(isLastRepeat ? 'off' : 'context')"
        >
          {{ isLastRepeat ? t('spotify.repeatOne') : t('spotify.repeat') }}
        </button>
        <div class="flex w-32 items-center gap-2" :aria-label="t('spotify.volumeAria')">
          <input
            type="range"
            min="0"
            max="100"
            :value="spotify.state.volume ?? 50"
            class="w-full accent-emerald-500"
            @input="spotify.setVolume(Number(($event.target as HTMLInputElement).value))"
          >
        </div>
      </div>
    </div>
  </section>

  <!-- Configuration Soloist -->
  <section :aria-label="t('spotify.configTitle')" class="mt-4 rounded-lg border border-slate-800 bg-slate-900 p-4">
    <div class="flex items-center justify-between">
      <h2 class="text-sm text-slate-400">{{ t('spotify.configTitle') }}</h2>
      <button
        type="button"
        class="rounded border border-slate-600 px-2 py-1 text-xs text-slate-200 hover:border-slate-400"
        @click="settingsOpen ? (settingsOpen = false) : openSettings()"
      >
        {{ settingsOpen ? t('spotify.close') : t('spotify.modify') }}
      </button>
    </div>
    <p v-if="!settingsOpen" class="mt-2 text-sm text-slate-500">
      {{ t('spotify.configSummary') }}
    </p>

    <form v-else-if="settings" class="mt-3 grid grid-cols-1 gap-3 sm:grid-cols-2" @submit.prevent="saveSettings">
      <label class="text-sm text-slate-400">
        {{ t('spotify.apiKeyLabel') }}
        <input
          v-model="settings.soloist_api_key"
          type="password"
          autocomplete="off"
          class="mt-1 w-full rounded border border-slate-700 bg-slate-950 px-2 py-1 text-sm text-slate-100 focus:border-emerald-500 focus:outline-none"
        >
        <span class="mt-1 block text-xs text-slate-600">{{ t('spotify.apiKeyHint') }}</span>
      </label>
      <label class="text-sm text-slate-400">
        {{ t('spotify.deviceNameLabel') }}
        <input
          v-model="settings.soloist_device_name"
          type="text"
          required
          class="mt-1 w-full rounded border border-slate-700 bg-slate-950 px-2 py-1 text-sm text-slate-100 focus:border-emerald-500 focus:outline-none"
        >
      </label>
      <label class="text-sm text-slate-400">
        {{ t('spotify.pathLabel') }}
        <input
          v-model="settings.soloist_path"
          type="text"
          required
          class="mt-1 w-full rounded border border-slate-700 bg-slate-950 px-2 py-1 text-sm text-slate-100 focus:border-emerald-500 focus:outline-none"
        >
      </label>
      <label class="text-sm text-slate-400">
        {{ t('spotify.wsPortLabel') }}
        <input
          v-model.number="settings.soloist_ws_port"
          type="number"
          min="1"
          max="65535"
          required
          class="mt-1 w-full rounded border border-slate-700 bg-slate-950 px-2 py-1 text-sm text-slate-100 focus:border-emerald-500 focus:outline-none"
        >
      </label>
      <label class="text-sm text-slate-400">
        {{ t('spotify.dataDirLabel') }}
        <input
          v-model="settings.soloist_data_dir"
          type="text"
          class="mt-1 w-full rounded border border-slate-700 bg-slate-950 px-2 py-1 text-sm text-slate-100 focus:border-emerald-500 focus:outline-none"
        >
      </label>
      <label class="text-sm text-slate-400">
        {{ t('spotify.cacheDirLabel') }}
        <input
          v-model="settings.soloist_cache_dir"
          type="text"
          class="mt-1 w-full rounded border border-slate-700 bg-slate-950 px-2 py-1 text-sm text-slate-100 focus:border-emerald-500 focus:outline-none"
        >
      </label>
      <label class="text-sm text-slate-400">
        {{ t('spotify.cacheSizeLabel') }}
        <input
          v-model.number="settings.soloist_cache_size_mb"
          type="number"
          min="0"
          class="mt-1 w-full rounded border border-slate-700 bg-slate-950 px-2 py-1 text-sm text-slate-100 focus:border-emerald-500 focus:outline-none"
        >
      </label>
      <label class="text-sm text-slate-400">
        {{ t('spotify.audioDeviceLabel') }}
        <input
          v-model="settings.soloist_audio_device"
          type="text"
          class="mt-1 w-full rounded border border-slate-700 bg-slate-950 px-2 py-1 text-sm text-slate-100 focus:border-emerald-500 focus:outline-none"
        >
      </label>
      <label class="text-sm text-slate-400">
        {{ t('spotify.initialVolumeLabel') }}
        <input
          v-model.number="settings.soloist_initial_volume"
          type="number"
          min="0"
          max="100"
          required
          class="mt-1 w-full rounded border border-slate-700 bg-slate-950 px-2 py-1 text-sm text-slate-100 focus:border-emerald-500 focus:outline-none"
        >
      </label>
      <div class="flex items-end">
        <button
          type="submit"
          class="rounded bg-emerald-600 px-3 py-1.5 text-sm font-medium text-white hover:bg-emerald-500 disabled:opacity-50"
          :disabled="spotify.loading"
        >
          {{ t('common.save') }}
        </button>
      </div>
    </form>
    <p v-else class="mt-3 text-sm text-slate-500">{{ t('spotify.configUnavailable') }}</p>
  </section>
</template>
