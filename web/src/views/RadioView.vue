<script setup lang="ts">
import { onMounted, onUnmounted, ref } from 'vue'

import { useRadioStore } from '@/stores/radio'

const radio = useRadioStore()
const playlistUrl = ref('')
let pollTimer: ReturnType<typeof setInterval> | null = null

onMounted(async () => {
  await radio.loadStatus()
  await radio.loadStations()
  // Rafraîchit la lecture en cours.
  pollTimer = setInterval(() => {
    void radio.loadStatus()
  }, 5000)
})

onUnmounted(() => {
  if (pollTimer) clearInterval(pollTimer)
})

function importPlaylist() {
  const url = playlistUrl.value.trim()
  if (!url) return
  void radio.importPlaylist(url)
  playlistUrl.value = ''
}

/** Téléversement : lit le fichier playlist local et l'envoie au serveur. */
async function importFile(event: Event) {
  const input = event.target as HTMLInputElement
  const file = input.files?.[0]
  if (!file) return
  const content = await file.text()
  await radio.importContent(content)
  input.value = ''
}

function isCurrent(url: string): boolean {
  return radio.status?.playing?.url === url
}
</script>

<template>
  <div v-if="radio.error" class="mb-4 rounded border border-red-500/50 bg-red-500/10 p-3 text-sm text-red-300">
    {{ radio.error }}
  </div>

  <!-- Station en cours de lecture -->
  <section v-if="radio.status?.playing" aria-label="Lecture en cours" class="rounded-lg border border-emerald-500/50 bg-emerald-500/10 p-4">
    <div class="flex items-center justify-between gap-4">
      <div class="min-w-0">
        <h2 class="truncate text-base font-medium text-emerald-200">
          {{ radio.status.playing.name }}
        </h2>
        <p class="mt-1 truncate text-xs text-slate-400">
          {{ radio.status.playing.url }}
        </p>
      </div>
      <button
        type="button"
        class="shrink-0 rounded border border-slate-600 px-3 py-1 text-sm text-slate-200 hover:border-slate-400 disabled:opacity-50"
        :disabled="radio.loading"
        @click="radio.stopPlayback()"
      >
        Arrêter la lecture
      </button>
    </div>
  </section>

  <!-- Import de playlist -->
  <section aria-label="Import d'une playlist" class="mt-4">
    <form class="flex flex-wrap items-center gap-2" @submit.prevent="importPlaylist">
      <label for="playlist-url" class="text-sm text-slate-400">Playlist VLC (XSPF) ou M3U</label>
      <input
        id="playlist-url"
        v-model="playlistUrl"
        type="url"
        placeholder="https://exemple.org/playlist.xspf"
        required
        class="min-w-64 flex-1 rounded border border-slate-700 bg-slate-900 px-3 py-1.5 text-sm text-slate-100 placeholder:text-slate-500 focus:border-emerald-500 focus:outline-none"
      />
      <button
        type="submit"
        class="rounded bg-emerald-600 px-3 py-1.5 text-sm font-medium text-white hover:bg-emerald-500 disabled:opacity-50"
        :disabled="radio.loading"
      >
        Importer
      </button>
    </form>
    <div class="mt-2 flex items-center gap-2">
      <label
        class="cursor-pointer rounded border border-slate-700 px-3 py-1 text-sm text-slate-300 hover:border-slate-500"
        :class="{ 'pointer-events-none opacity-50': radio.loading }"
      >
        Importer depuis un fichier…
        <input
          type="file"
          accept=".xspf,.m3u,.m3u8,.txt,application/xml,text/plain"
          class="hidden"
          @change="importFile"
        />
      </label>
      <span class="text-xs text-slate-500">Playlist VLC (XSPF) ou M3U locale</span>
    </div>
  </section>

  <!-- Stations -->
  <section aria-label="Stations" class="mt-4">
    <h2 v-if="radio.stations.length" class="mb-2 text-sm text-slate-400">
      Stations ({{ radio.stations.length }})
    </h2>
    <div v-if="!radio.stations.length" class="rounded-lg border border-slate-800 bg-slate-900 p-6 text-center">
      <p class="text-sm text-slate-400">
        Aucune station importée pour l'instant.
      </p>
      <p class="mt-1 text-sm text-slate-500">
        Importez une playlist VLC (XSPF) ou M3U : les stations seront mémorisées, même après un redémarrage.
      </p>
    </div>
    <ul v-else class="divide-y divide-slate-800 overflow-hidden rounded-lg border border-slate-800">
      <li
        v-for="station in radio.stations"
        :key="station.url"
        class="flex items-center justify-between gap-2 bg-slate-900 px-4 py-2"
        :class="{ 'bg-emerald-500/10': isCurrent(station.url) }"
      >
        <span class="min-w-0 truncate text-sm">
          {{ station.name }}
        </span>
        <span class="flex shrink-0 items-center gap-2">
          <button
            type="button"
            class="rounded px-1.5 py-0.5 text-sm"
            :class="station.favorite ? 'text-amber-400' : 'text-slate-500 hover:text-amber-300'"
            :title="station.favorite ? 'Retirer des favoris' : 'Ajouter aux favoris'"
            @click="radio.toggleFavorite(station.url)"
          >
            {{ station.favorite ? '★' : '☆' }}
          </button>
          <button
            type="button"
            class="rounded px-1.5 py-0.5 text-sm text-slate-500 hover:text-red-300"
            title="Supprimer la station"
            @click="radio.removeStation(station.url)"
          >
            ×
          </button>
          <button
            v-if="!isCurrent(station.url)"
            type="button"
            class="rounded bg-slate-800 px-2 py-1 text-xs text-slate-100 hover:bg-slate-700 disabled:opacity-50"
            :disabled="radio.loading"
            @click="radio.play(station.url)"
          >
            Écouter
          </button>
          <span v-else class="text-xs text-emerald-400">En lecture</span>
        </span>
      </li>
    </ul>
  </section>
</template>
