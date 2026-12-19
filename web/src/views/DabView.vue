<script setup lang="ts">
import { onMounted, onUnmounted, ref } from 'vue'

import { useDabStore } from '@/stores/dab'
import { useSourcesStore } from '@/stores/sources'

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
  // Rafraîchit périodiquement SNR, synchronisation et DLS.
  pollTimer = setInterval(() => {
    void dab.loadStatus().then(() => dab.loadServices())
  }, 5000)
})

onUnmounted(() => {
  if (pollTimer) clearInterval(pollTimer)
})

function start() {
  const channel = channelInput.value.trim()
  void dab.start(channel || undefined)
}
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
        :disabled="dab.loading"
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
        v-if="dab.status?.running"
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

  <!-- Liste des services -->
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
        <button
          v-if="dab.currentSid !== service.sid"
          type="button"
          class="rounded bg-slate-800 px-2 py-1 text-xs text-slate-100 hover:bg-slate-700"
          @click="dab.play(service.sid)"
        >
          Écouter
        </button>
        <span v-else class="text-xs text-emerald-400">En lecture</span>
      </li>
    </ul>
    <p v-else-if="dab.status?.running && !dab.services.length" class="mt-2 text-sm text-slate-500">
      Aucun service décodé pour l'instant (FIC en cours de réception ou signal faible).
    </p>
  </section>
</template>
