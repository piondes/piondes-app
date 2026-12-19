<script setup lang="ts">
import { computed, onMounted, onUnmounted } from 'vue'
import { useI18n } from 'vue-i18n'

import { useDabStore } from '@/stores/dab'

interface Station {
  channel: string
  sid: string
  label: string
  pty: string | null
}

const dab = useDabStore()
const { t } = useI18n({ useScope: 'global' })
let pollTimer: ReturnType<typeof setInterval> | null = null

onMounted(async () => {
  await dab.loadStatus()
  await dab.loadScan()
  await dab.loadFavorites()
  // Rafraîchit la lecture en cours (DLS, SNR) et la progression du scan.
  pollTimer = setInterval(() => {
    void dab.loadStatus()
    if (dab.scanning) void dab.loadScan()
  }, 5000)
})

onUnmounted(() => {
  if (pollTimer) clearInterval(pollTimer)
})

/**
 * Stations connues : favoris d'abord, puis stations du dernier scan
 * (sans doublon). Le canal est un détail d'implémentation : il n'est
 * jamais affiché, la commutation est transparente au changement de station.
 */
const stations = computed<Station[]>(() => {
  const favorites: Station[] = dab.favorites.map((favorite) => ({
    channel: favorite.channel,
    sid: favorite.sid,
    label: favorite.label,
    pty: null,
  }))
  const known = new Set(favorites.map((s) => `${s.channel}:${s.sid}`))
  const others: Station[] = (dab.scan?.hits ?? [])
    .filter((hit) => !known.has(`${hit.channel}:${hit.sid}`))
    .map((hit) => ({ channel: hit.channel, sid: hit.sid, label: hit.label, pty: hit.pty }))
    .sort((a, b) => a.label.localeCompare(b.label))
  return [...favorites, ...others]
})

function isCurrent(station: Station): boolean {
  return dab.currentSid === station.sid
}

function toggleFavorite(station: Station) {
  void dab.toggleFavorite(station)
}
</script>

<template>
  <div v-if="dab.error" class="mb-4 rounded border border-red-500/50 bg-red-500/10 p-3 text-sm text-red-300">
    {{ dab.error }}
  </div>

  <!-- Station en cours de lecture -->
  <section v-if="dab.status?.current" :aria-label="t('dab.nowPlaying')" class="rounded-lg border border-emerald-500/50 bg-emerald-500/10 p-4">
    <div class="flex items-center justify-between gap-4">
      <div class="min-w-0">
        <h2 class="truncate text-base font-medium text-emerald-200">
          {{ dab.status.current.label }}
        </h2>
        <p v-if="dab.status.current.dls" class="mt-1 truncate text-sm text-slate-300">
          {{ dab.status.current.dls }}
        </p>
        <p
          v-if="dab.status.error"
          class="mt-1 text-sm text-amber-400"
        >
          {{ dab.status.error }}
        </p>
        <p v-else-if="dab.status.synced && dab.status.snr !== null" class="mt-1 text-xs text-slate-400">
          SNR {{ dab.status.snr.toFixed(0) }} dB
        </p>
      </div>
      <button
        type="button"
        class="shrink-0 rounded border border-slate-600 px-3 py-1 text-sm text-slate-200 hover:border-slate-400 disabled:opacity-50"
        :disabled="dab.loading"
        @click="dab.stopPlayback()"
      >
        {{ t('common.stopPlayback') }}
      </button>
    </div>
  </section>

  <!-- Recherche de stations -->
  <section :aria-label="t('dab.scan')" class="mt-4">
    <div class="flex flex-wrap items-center gap-3">
      <button
        v-if="!dab.scanning"
        type="button"
        class="rounded bg-emerald-600 px-3 py-1 text-sm font-medium text-white hover:bg-emerald-500 disabled:opacity-50"
        :disabled="dab.loading"
        @click="dab.scanAllChannels()"
      >
        {{ stations.length ? t('dab.searchNew') : t('dab.search') }}
      </button>
      <template v-else>
        <button
          type="button"
          class="rounded border border-slate-600 px-3 py-1 text-sm text-slate-200 hover:border-slate-400"
          @click="dab.cancelScan()"
        >
          {{ t('dab.cancelScan') }}
        </button>
        <div class="min-w-40 flex-1">
          <div class="h-1.5 overflow-hidden rounded-full bg-slate-800">
            <div
              class="h-full bg-emerald-500 transition-all"
              :style="{ width: `${(dab.scan!.channels_done / Math.max(dab.scan!.channels_total, 1)) * 100}%` }"
            />
          </div>
        </div>
        <span class="text-sm text-slate-400">
          {{
            t('dab.scanProgress', {
              done: dab.scan!.channels_done,
              total: dab.scan!.channels_total,
              n: dab.scan!.hits.length,
            }, dab.scan!.hits.length)
          }}
        </span>
      </template>
      <span v-if="dab.scan?.phase === 'done' && !dab.scanning" class="text-sm text-slate-500">
        {{ t('dab.scanDone') }}
      </span>
    </div>
    <p v-if="dab.scan?.error" class="mt-2 text-sm text-amber-400">{{ dab.scan.error }}</p>
  </section>

  <!-- Stations -->
  <section :aria-label="t('common.stations')" class="mt-4">
    <h2 v-if="stations.length" class="mb-2 text-sm text-slate-400">{{ t('dab.stations') }}</h2>
    <div v-if="!stations.length" class="rounded-lg border border-slate-800 bg-slate-900 p-6 text-center">
      <p class="text-sm text-slate-400">
        {{ t('dab.noStationsTitle') }}
      </p>
      <p class="mt-1 text-sm text-slate-500">
        {{ t('dab.noStationsHint') }}
      </p>
    </div>
    <ul v-else class="divide-y divide-slate-800 overflow-hidden rounded-lg border border-slate-800">
      <li
        v-for="station in stations"
        :key="`${station.channel}:${station.sid}`"
        class="flex items-center justify-between bg-slate-900 px-4 py-2"
        :class="{ 'bg-emerald-500/10': isCurrent(station) }"
      >
        <span class="min-w-0 truncate text-sm">
          {{ station.label }}
          <span v-if="station.pty" class="ml-2 text-xs text-slate-500">{{ station.pty }}</span>
        </span>
        <span class="flex shrink-0 items-center gap-2">
          <button
            type="button"
            class="rounded px-1.5 py-0.5 text-sm"
            :class="dab.isFavorite(station.channel, station.sid) ? 'text-amber-400' : 'text-slate-500 hover:text-amber-300'"
            :title="dab.isFavorite(station.channel, station.sid) ? t('common.removeFavorite') : t('common.addFavorite')"
            @click="toggleFavorite(station)"
          >
            {{ dab.isFavorite(station.channel, station.sid) ? '★' : '☆' }}
          </button>
          <button
            v-if="!isCurrent(station)"
            type="button"
            class="rounded bg-slate-800 px-2 py-1 text-xs text-slate-100 hover:bg-slate-700 disabled:opacity-50"
            :disabled="dab.scanning"
            @click="dab.play(station.sid, station.channel)"
          >
            {{ t('common.listen') }}
          </button>
          <span v-else class="text-xs text-emerald-400">{{ t('common.playing') }}</span>
        </span>
      </li>
    </ul>
  </section>
</template>
