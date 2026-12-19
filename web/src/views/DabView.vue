<script setup lang="ts">
import { computed, onMounted, onUnmounted, ref } from 'vue'

import { useDabStore } from '@/stores/dab'
import { useSourcesStore } from '@/stores/sources'
import type { ScanHit } from '@/api/client'

const dab = useDabStore()
const sources = useSourcesStore()

const channelInput = ref('')
let pollTimer: ReturnType<typeof setInterval> | null = null

// Canal par défaut : celui de la configuration persistée.
if (sources.config) {
  channelInput.value = sources.config.dab_channel
} else {
  sources.load().then(() => {
    if (sources.config) channelInput.value = sources.config.dab_channel
  })
}

onMounted(async () => {
  await dab.loadStatus()
  await dab.loadServices()
  await dab.loadScan()
  await dab.loadFavorites()
  // Rafraîchit périodiquement SNR, synchronisation, DLS et progression du scan.
  pollTimer = setInterval(() => {
    void dab.loadStatus().then(() => dab.loadServices())
    if (dab.scanning) {
      void dab.loadScan()
    }
  }, 5000)
})

onUnmounted(() => {
  if (pollTimer) clearInterval(pollTimer)
})

function start() {
  const channel = channelInput.value.trim()
  void dab.start(channel || undefined)
}

/** Services trouvés par le scan, groupés par canal. */
const hitsByChannel = computed(() => {
  const groups = new Map<string, ScanHit[]>()
  for (const hit of dab.scan?.hits ?? []) {
    const list = groups.get(hit.channel) ?? []
    list.push(hit)
    groups.set(hit.channel, list)
  }
  return [...groups.entries()].sort(([a], [b]) => a.localeCompare(b))
})
</script>

<template>
  <div v-if="dab.error" class="mb-4 rounded border border-red-500/50 bg-red-500/10 p-3 text-sm text-red-300">
    {{ dab.error }}
  </div>

  <!-- Contrôle de réception -->
  <section aria-label="Réception" class="rounded-lg border border-slate-800 bg-slate-900 p-4">
    <div class="flex flex-wrap items-center gap-3">
      <label for="channel" class="text-sm text-slate-400">Canal</label>
      <input
        id="channel"
        v-model="channelInput"
        type="text"
        placeholder="12A"
        class="w-20 rounded border border-slate-700 bg-slate-950 px-2 py-1 text-sm focus:border-emerald-500 focus:outline-none"
        :disabled="dab.status?.running"
      >
      <button
        v-if="!dab.status?.running"
        type="button"
        class="rounded bg-emerald-600 px-3 py-1 text-sm font-medium text-white hover:bg-emerald-500 disabled:opacity-50"
        :disabled="dab.loading || dab.scanning"
        @click="start"
      >
        Démarrer la réception
      </button>
      <button
        v-else
        type="button"
        class="rounded border border-slate-600 px-3 py-1 text-sm text-slate-200 hover:border-slate-400 disabled:opacity-50"
        :disabled="dab.loading"
        @click="dab.stop()"
      >
        Arrêter la réception
      </button>
      <span
        v-if="dab.status?.scanning"
        class="ml-auto text-sm text-amber-400"
      >
        Scan des canaux en cours…
      </span>
      <span
        v-else-if="dab.status?.running"
        class="ml-auto text-sm"
        :class="dab.status.synced ? 'text-emerald-400' : 'text-amber-400'"
      >
        {{ dab.status.synced ? 'Synchronisé' : 'Recherche du signal…' }}
        <template v-if="dab.status.snr !== null"> · SNR {{ dab.status.snr.toFixed(0) }} dB</template>
      </span>
    </div>
    <p v-if="dab.status?.ensemble" class="mt-2 text-sm text-slate-400">
      Ensemble : {{ dab.status.ensemble }}
    </p>
    <p v-if="dab.status?.error" class="mt-2 text-sm text-amber-400">
      {{ dab.status.error }}
    </p>
  </section>

  <!-- Scan de tous les canaux -->
  <section aria-label="Recherche des canaux" class="mt-4 rounded-lg border border-slate-800 bg-slate-900 p-4">
    <div class="flex flex-wrap items-center gap-3">
      <button
        v-if="!dab.scanning"
        type="button"
        class="rounded bg-emerald-600 px-3 py-1 text-sm font-medium text-white hover:bg-emerald-500 disabled:opacity-50"
        :disabled="dab.loading"
        @click="dab.scanAllChannels()"
      >
        Rechercher tous les canaux
      </button>
      <button
        v-else
        type="button"
        class="rounded border border-slate-600 px-3 py-1 text-sm text-slate-200 hover:border-slate-400"
        @click="dab.cancelScan()"
      >
        Annuler la recherche
      </button>

      <template v-if="dab.scan && dab.scan.phase !== 'idle'">
        <div class="min-w-40 flex-1">
          <div class="h-1.5 overflow-hidden rounded-full bg-slate-800">
            <div
              class="h-full bg-emerald-500 transition-all"
              :style="{ width: `${(dab.scan.channels_done / Math.max(dab.scan.channels_total, 1)) * 100}%` }"
            />
          </div>
        </div>
        <span class="text-sm text-slate-400">
          {{ dab.scan.channels_done }}/{{ dab.scan.channels_total }} canaux
          <template v-if="dab.scanning && dab.scan.current_channel">· {{ dab.scan.current_channel }}</template>
          · {{ dab.scan.hits.length }} station{{ dab.scan.hits.length > 1 ? 's' : '' }}
        </span>
      </template>
    </div>
    <p v-if="dab.scan?.error" class="mt-2 text-sm text-amber-400">{{ dab.scan.error }}</p>
    <p v-if="dab.scan?.phase === 'done'" class="mt-2 text-sm text-slate-500">Recherche terminée.</p>
    <p v-if="dab.scan?.phase === 'cancelled'" class="mt-2 text-sm text-slate-500">Recherche annulée.</p>

    <div v-if="hitsByChannel.length" class="mt-3 space-y-4">
      <div v-for="[channel, hits] in hitsByChannel" :key="channel">
        <h3 class="mb-1 text-xs font-semibold uppercase tracking-wide text-slate-500">
          Canal {{ channel }}
        </h3>
        <ul class="divide-y divide-slate-800 overflow-hidden rounded-lg border border-slate-800">
          <li
            v-for="hit in hits"
            :key="hit.sid"
            class="flex items-center justify-between bg-slate-950 px-3 py-1.5"
          >
            <span class="text-sm">
              {{ hit.label }}
              <span v-if="hit.pty" class="ml-2 text-xs text-slate-500">{{ hit.pty }}</span>
            </span>
            <span class="flex items-center gap-2">
              <button
                type="button"
                class="rounded px-1.5 py-0.5 text-sm"
                :class="dab.isFavorite(hit.channel, hit.sid) ? 'text-amber-400' : 'text-slate-500 hover:text-amber-300'"
                :title="dab.isFavorite(hit.channel, hit.sid) ? 'Retirer des favoris' : 'Ajouter aux favoris'"
                @click="dab.toggleFavorite(hit)"
              >
                {{ dab.isFavorite(hit.channel, hit.sid) ? '★' : '☆' }}
              </button>
              <button
                type="button"
                class="rounded bg-slate-800 px-2 py-0.5 text-xs text-slate-100 hover:bg-slate-700 disabled:opacity-50"
                :disabled="dab.scanning"
                @click="dab.play(hit.sid, hit.channel)"
              >
                Écouter
              </button>
            </span>
          </li>
        </ul>
      </div>
    </div>
  </section>

  <!-- Favoris -->
  <section aria-label="Favoris" class="mt-4">
    <h2 class="mb-2 text-sm text-slate-400">Favoris</h2>
    <div v-if="!dab.favorites.length" class="rounded border border-slate-800 bg-slate-900 p-3 text-sm text-slate-500">
      Aucun favori : lancez une recherche puis touchez l'étoile d'une station.
    </div>
    <ul v-else class="divide-y divide-slate-800 overflow-hidden rounded-lg border border-slate-800">
      <li
        v-for="favorite in dab.favorites"
        :key="`${favorite.channel}:${favorite.sid}`"
        class="flex items-center justify-between bg-slate-900 px-4 py-2"
        :class="{ 'bg-emerald-500/10': dab.currentSid === favorite.sid }"
      >
        <span class="text-sm">
          {{ favorite.label }}
          <span class="ml-2 text-xs text-slate-500">{{ favorite.channel }}</span>
        </span>
        <span class="flex items-center gap-2">
          <button
            v-if="dab.currentSid !== favorite.sid"
            type="button"
            class="rounded bg-slate-800 px-2 py-1 text-xs text-slate-100 hover:bg-slate-700 disabled:opacity-50"
            :disabled="dab.scanning"
            @click="dab.play(favorite.sid, favorite.channel)"
          >
            Écouter
          </button>
          <span v-else class="text-xs text-emerald-400">En lecture</span>
          <button
            type="button"
            class="rounded px-1.5 py-0.5 text-sm text-slate-500 hover:text-red-400"
            title="Retirer des favoris"
            @click="dab.removeFavorite(favorite)"
          >
            ✕
          </button>
        </span>
      </li>
    </ul>
  </section>

  <!-- Programme en cours -->
  <section v-if="dab.status?.current" aria-label="Programme en cours" class="mt-4 rounded-lg border border-emerald-500/50 bg-emerald-500/10 p-4">
    <div class="flex items-center justify-between">
      <div>
        <h2 class="text-base font-medium text-emerald-200">
          {{ dab.status.current.label }}
        </h2>
        <p v-if="dab.status.current.dls" class="mt-1 text-sm text-slate-300">
          {{ dab.status.current.dls }}
        </p>
      </div>
      <button
        type="button"
        class="rounded border border-slate-600 px-3 py-1 text-sm text-slate-200 hover:border-slate-400 disabled:opacity-50"
        :disabled="dab.loading"
        @click="dab.stopPlayback()"
      >
        Arrêter la lecture
      </button>
    </div>
  </section>

  <!-- Liste des services de l'ensemble accordé -->
  <section aria-label="Services" class="mt-4">
    <h2 v-if="dab.status?.running" class="mb-2 text-sm text-slate-400">
      Services de l'ensemble (canal {{ dab.status.channel }})
    </h2>
    <div v-else class="mt-4 rounded border border-slate-800 bg-slate-900 p-4 text-sm text-slate-400">
      Démarrez la réception pour voir les stations disponibles.
    </div>
    <ul v-if="dab.services.length" class="divide-y divide-slate-800 overflow-hidden rounded-lg border border-slate-800">
      <li
        v-for="service in dab.services"
        :key="service.sid"
        class="flex items-center justify-between bg-slate-900 px-4 py-2"
        :class="{ 'bg-emerald-500/10': dab.currentSid === service.sid }"
      >
        <div>
          <span class="text-sm">{{ service.label }}</span>
          <span v-if="service.pty" class="ml-2 text-xs text-slate-500">{{ service.pty }}</span>
        </div>
        <span class="flex items-center gap-2">
          <button
            type="button"
            class="rounded px-1.5 py-0.5 text-sm"
            :class="dab.isFavorite(dab.status?.channel ?? '', service.sid) ? 'text-amber-400' : 'text-slate-500 hover:text-amber-300'"
            :title="dab.isFavorite(dab.status?.channel ?? '', service.sid) ? 'Retirer des favoris' : 'Ajouter aux favoris'"
            @click="dab.toggleFavorite({ channel: dab.status?.channel ?? '', sid: service.sid, label: service.label })"
          >
            {{ dab.isFavorite(dab.status?.channel ?? '', service.sid) ? '★' : '☆' }}
          </button>
          <button
            v-if="dab.currentSid !== service.sid"
            type="button"
            class="rounded bg-slate-800 px-2 py-1 text-xs text-slate-100 hover:bg-slate-700"
            @click="dab.play(service.sid)"
          >
            Écouter
          </button>
          <span v-else class="text-xs text-emerald-400">En lecture</span>
        </span>
      </li>
    </ul>
    <p v-else-if="dab.status?.running && !dab.services.length" class="mt-2 text-sm text-slate-500">
      Aucun service décodé pour l'instant (FIC en cours de réception ou signal faible).
    </p>
  </section>
</template>
