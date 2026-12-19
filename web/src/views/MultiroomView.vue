<script setup lang="ts">
import { computed, onMounted, onUnmounted, ref } from 'vue'

import { useMultiroomStore } from '@/stores/multiroom'

const mr = useMultiroomStore()
const host = ref('')
const port = ref(1704)
const latency = ref(0)
const player = ref('pipewire')
let pollTimer: ReturnType<typeof setInterval> | null = null

onMounted(async () => {
  await mr.loadStatus()
  host.value = mr.status?.host ?? ''
  port.value = mr.status?.port ?? 1704
  latency.value = mr.status?.latency ?? 0
  player.value = 'pipewire'
  pollTimer = setInterval(() => {
    void mr.loadStatus()
  }, 5000)
})

onUnmounted(() => {
  if (pollTimer) clearInterval(pollTimer)
})

const hostDirty = computed(() => host.value.trim() !== (mr.status?.host ?? ''))
const settingsDirty = computed(
  () =>
    hostDirty.value ||
    port.value !== (mr.status?.port ?? 1704) ||
    latency.value !== (mr.status?.latency ?? 0),
)

function saveAndJoin() {
  void mr.saveAndJoin({
    snapserver_host: host.value.trim() || null,
    snapserver_port: port.value,
    snapclient_latency: latency.value,
    snapclient_player: player.value,
  })
}

function leave() {
  void mr.leave()
}
</script>

<template>
  <div v-if="mr.error" class="mb-4 rounded border border-red-500/50 bg-red-500/10 p-3 text-sm text-red-300">
    {{ mr.error }}
  </div>

  <!-- État du multiroom -->
  <section aria-label="État du multiroom" class="rounded-lg border p-4"
    :class="mr.status?.connected
      ? 'border-emerald-500/50 bg-emerald-500/10'
      : 'border-slate-800 bg-slate-900'">
    <div class="flex items-center justify-between gap-4">
      <div class="min-w-0">
        <h2 class="text-base font-medium"
          :class="mr.status?.connected ? 'text-emerald-200' : 'text-slate-200'">
          {{ mr.status?.connected ? 'Connecté au multiroom' : mr.status?.running ? 'En cours de connexion' : 'Non démarré' }}
        </h2>
        <p class="mt-1 truncate text-xs text-slate-400">
          <template v-if="mr.status?.host">snapserver {{ mr.status.host }}:{{ mr.status.port }}</template>
          <template v-else>aucun snapserver configuré</template>
        </p>
        <p v-if="mr.status?.detail" class="mt-1 truncate text-xs text-slate-500">
          {{ mr.status.detail }}
        </p>
      </div>
      <div class="flex shrink-0 gap-2">
        <button
          type="button"
          class="rounded bg-emerald-600 px-3 py-1.5 text-sm font-medium text-white hover:bg-emerald-500 disabled:opacity-50"
          :disabled="mr.loading"
          @click="mr.join()"
        >
          Rejoindre
        </button>
        <button
          v-if="mr.status?.running"
          type="button"
          class="rounded border border-slate-600 px-3 py-1.5 text-sm text-slate-200 hover:border-slate-400 disabled:opacity-50"
          :disabled="mr.loading"
          @click="leave"
        >
          Quitter
        </button>
      </div>
    </div>
    <p class="mt-2 text-xs text-slate-500">
      Le multiroom joue en parallèle des sources locales : l'audio du snapserver sort sur le DAC,
      mélangé par PipeWire.
    </p>
  </section>

  <!-- Réglages -->
  <section aria-label="Réglages multiroom" class="mt-4 rounded-lg border border-slate-800 p-4">
    <h2 class="mb-3 text-sm text-slate-400">Réglages du snapserver</h2>
    <form class="flex flex-wrap items-end gap-3" @submit.prevent="saveAndJoin">
      <label class="flex flex-1 flex-col gap-1 text-sm text-slate-300">
        Adresse du snapserver
        <input
          v-model="host"
          type="text"
          placeholder="192.168.1.10 ou homeserver.local"
          class="rounded border border-slate-700 bg-slate-900 px-3 py-1.5 text-sm text-slate-100 placeholder:text-slate-500 focus:border-emerald-500 focus:outline-none"
        />
      </label>
      <label class="flex w-24 flex-col gap-1 text-sm text-slate-300">
        Port
        <input
          v-model.number="port"
          type="number"
          min="1"
          max="65535"
          class="rounded border border-slate-700 bg-slate-900 px-3 py-1.5 text-sm text-slate-100 focus:border-emerald-500 focus:outline-none"
        />
      </label>
      <label class="flex w-28 flex-col gap-1 text-sm text-slate-300">
        Latence (ms)
        <input
          v-model.number="latency"
          type="number"
          min="0"
          max="10000"
          class="rounded border border-slate-700 bg-slate-900 px-3 py-1.5 text-sm text-slate-100 focus:border-emerald-500 focus:outline-none"
        />
      </label>
      <label class="flex w-32 flex-col gap-1 text-sm text-slate-300">
        Lecteur
        <select
          v-model="player"
          class="rounded border border-slate-700 bg-slate-900 px-3 py-1.5 text-sm text-slate-100 focus:border-emerald-500 focus:outline-none"
        >
          <option value="pipewire">PipeWire</option>
          <option value="alsa">ALSA</option>
          <option value="pulse">PulseAudio</option>
        </select>
      </label>
      <button
        type="submit"
        class="rounded bg-emerald-600 px-3 py-1.5 text-sm font-medium text-white hover:bg-emerald-500 disabled:opacity-50"
        :disabled="mr.loading || !settingsDirty"
      >
        Enregistrer et rejoindre
      </button>
    </form>
    <p class="mt-2 text-xs text-slate-500">
      Rien ne démarre tout seul : le client snapcast et le partage se lancent uniquement depuis
      cette page. Latence 0 = défaut du serveur ; augmentez-la si le son sature sur le réseau Wi-Fi.
    </p>
  </section>

  <!-- Serveur Snapcast local : le Pi diffuse aux autres pièces -->
  <section
    aria-label="Serveur Snapcast local"
    class="mt-4 rounded-lg border p-4"
    :class="mr.status?.server.running
      ? 'border-emerald-500/50 bg-emerald-500/10'
      : 'border-slate-800 bg-slate-900'"
  >
    <div class="flex items-center justify-between gap-4">
      <div class="min-w-0">
        <h2 class="text-base font-medium"
          :class="mr.status?.server.running ? 'text-emerald-200' : 'text-slate-200'">
          Serveur Snapcast local
        </h2>
        <p class="mt-1 text-xs text-slate-400">
          {{ mr.status?.server.running
            ? `À l'écoute : les autres pièces se connectent au port ${mr.status?.port ?? 1704}`
            : 'Le Pi fait office de snapserver : les snapclients de la maison s\'y raccordent' }}
        </p>
        <p v-if="mr.status?.server.detail" class="mt-1 truncate text-xs text-slate-500">
          {{ mr.status.server.detail }}
        </p>
      </div>
      <div class="flex shrink-0 gap-2">
        <button
          type="button"
          class="rounded bg-emerald-600 px-3 py-1.5 text-sm font-medium text-white hover:bg-emerald-500 disabled:opacity-50"
          :disabled="mr.loading"
          @click="mr.startServer()"
        >
          Démarrer
        </button>
        <button
          v-if="mr.status?.server.running"
          type="button"
          class="rounded border border-slate-600 px-3 py-1.5 text-sm text-slate-200 hover:border-slate-400 disabled:opacity-50"
          :disabled="mr.loading"
          @click="mr.stopServer()"
        >
          Arrêter
        </button>
      </div>
    </div>
    <p class="mt-2 text-xs text-slate-500">
      La configuration (source TCP du partage sur le port {{ mr.status?.sharing.port ?? 4953 }}, flux
      sur le port {{ mr.status?.port ?? 1704 }}) est générée automatiquement par piondes. Activez le
      partage ci-dessous pour diffuser les sources du Pi vers les autres pièces.
    </p>
  </section>

  <!-- Mode partage : sources locales vers le snapserver -->
  <section aria-label="Partage des sources locales" class="mt-4 rounded-lg border border-slate-800 p-4">
    <div class="flex items-center justify-between gap-4">
      <div class="min-w-0">
        <h2 class="text-base font-medium text-slate-200">Partager les sources du Pi</h2>
        <p class="mt-1 text-xs text-slate-400">
          Les sources locales (DAB+, Spotify, Bluetooth, radio internet) sont routées vers un sink
          virtuel et poussées au snapserver : la diffusion passe dans toutes les pièces.
        </p>
        <p
          v-if="mr.status?.sharing.detail"
          class="mt-1 truncate text-xs"
          :class="mr.status?.sharing.connected ? 'text-emerald-400' : 'text-slate-500'"
        >
          {{ mr.status.sharing.detail }}
        </p>
      </div>
      <label class="flex shrink-0 cursor-pointer items-center gap-2 text-sm text-slate-300">
        <input
          type="checkbox"
          class="h-4 w-4 accent-emerald-600"
          :checked="mr.status?.sharing.enabled"
          :disabled="mr.loading"
          @change="mr.setSharing(($event.target as HTMLInputElement).checked)"
        />
        Partage
      </label>
    </div>
    <p class="mt-2 text-xs text-slate-500">
      <template v-if="mr.status?.server.running">
        Serveur local actif : la source TCP est déjà déclarée par piondes, renseignez simplement
        l'adresse du Pi ci-dessus (ou 127.0.0.1) avant d'activer le partage.
      </template>
      <template v-else>
        Prérequis côté snapserver : une source TCP en mode serveur, p.ex.
        <code class="rounded bg-slate-800 px-1">tcp://0.0.0.0:{{ mr.status?.sharing.port ?? 4953 }}?name=PiOndes&amp;mode=server&amp;sampleformat=48000:16:2&amp;codec=pcm</code>,
        ou démarrez le serveur local ci-dessus.
      </template>
    </p>
  </section>
</template>
