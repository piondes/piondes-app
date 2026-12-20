<script setup lang="ts">
import { computed, onMounted, onUnmounted, ref } from 'vue'
import { useI18n } from 'vue-i18n'

import { fetchConfig } from '@/api/client'
import { useMultiroomStore } from '@/stores/multiroom'

const mr = useMultiroomStore()
const { t } = useI18n({ useScope: 'global' })
const host = ref('')
const port = ref(1704)
const latency = ref(0)
const player = ref('pipewire')
const autostart = ref<'off' | 'host' | 'mdns'>('off')
let pollTimer: ReturnType<typeof setInterval> | null = null

onMounted(async () => {
  await mr.loadStatus()
  host.value = mr.status?.host ?? ''
  port.value = mr.status?.port ?? 1704
  latency.value = mr.status?.latency ?? 0
  player.value = 'pipewire'
  autostart.value = (await fetchConfig()).multiroom_autostart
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
  <section :aria-label="t('multiroom.statusAria')" class="rounded-lg border p-4"
    :class="mr.status?.connected
      ? 'border-emerald-500/50 bg-emerald-500/10'
      : 'border-slate-800 bg-slate-900'">
    <div class="flex items-center justify-between gap-4">
      <div class="min-w-0">
        <h2 class="text-base font-medium"
          :class="mr.status?.connected ? 'text-emerald-200' : 'text-slate-200'">
          {{ mr.status?.receiving
            ? t('multiroom.receiving')
            : mr.status?.discovery
              ? t('multiroom.searching')
              : mr.status?.connected
                ? t('multiroom.connected')
                : mr.status?.running
                  ? t('multiroom.connecting')
                  : t('multiroom.notStarted') }}
        </h2>
        <p class="mt-1 truncate text-xs text-slate-400">
          <template v-if="mr.status?.host">
            {{ t('multiroom.server', { host: mr.status.host, port: mr.status.port }) }}
          </template>
          <template v-else>{{ t('multiroom.noServer') }}</template>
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
          {{ t('multiroom.join') }}
        </button>
        <button
          v-if="mr.status?.running"
          type="button"
          class="rounded border border-slate-600 px-3 py-1.5 text-sm text-slate-200 hover:border-slate-400 disabled:opacity-50"
          :disabled="mr.loading"
          @click="leave"
        >
          {{ t('multiroom.leave') }}
        </button>
      </div>
    </div>
    <p class="mt-2 text-xs text-slate-500">
      {{ t('multiroom.parallelNote') }}
    </p>
  </section>

  <!-- Réglages -->
  <section :aria-label="t('multiroom.settingsTitle')" class="mt-4 rounded-lg border border-slate-800 p-4">
    <h2 class="mb-3 text-sm text-slate-400">{{ t('multiroom.settingsTitle') }}</h2>
    <form class="flex flex-wrap items-end gap-3" @submit.prevent="saveAndJoin">
      <label class="flex flex-1 flex-col gap-1 text-sm text-slate-300">
        {{ t('multiroom.hostLabel') }}
        <input
          v-model="host"
          type="text"
          :placeholder="t('multiroom.hostPlaceholder')"
          class="rounded border border-slate-700 bg-slate-900 px-3 py-1.5 text-sm text-slate-100 placeholder:text-slate-500 focus:border-emerald-500 focus:outline-none"
        />
      </label>
      <label class="flex w-24 flex-col gap-1 text-sm text-slate-300">
        {{ t('multiroom.port') }}
        <input
          v-model.number="port"
          type="number"
          min="1"
          max="65535"
          class="rounded border border-slate-700 bg-slate-900 px-3 py-1.5 text-sm text-slate-100 focus:border-emerald-500 focus:outline-none"
        />
      </label>
      <label class="flex w-28 flex-col gap-1 text-sm text-slate-300">
        {{ t('multiroom.latency') }}
        <input
          v-model.number="latency"
          type="number"
          min="0"
          max="10000"
          class="rounded border border-slate-700 bg-slate-900 px-3 py-1.5 text-sm text-slate-100 focus:border-emerald-500 focus:outline-none"
        />
      </label>
      <label class="flex w-32 flex-col gap-1 text-sm text-slate-300">
        {{ t('multiroom.player') }}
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
        {{ t('multiroom.saveAndJoin') }}
      </button>
    </form>
    <p class="mt-2 text-xs text-slate-500">
      {{ t('multiroom.manualNote') }}
    </p>
    <div class="mt-4 flex flex-wrap items-end gap-3 border-t border-slate-800 pt-4">
      <label class="flex flex-1 flex-col gap-1 text-sm text-slate-300">
        {{ t('multiroom.autostartLabel') }}
        <select
          v-model="autostart"
          class="rounded border border-slate-700 bg-slate-900 px-3 py-1.5 text-sm text-slate-100 focus:border-emerald-500 focus:outline-none"
          :disabled="mr.loading"
          @change="mr.saveAutostart(autostart)"
        >
          <option value="off">{{ t('multiroom.autostartOff') }}</option>
          <option value="host">{{ t('multiroom.autostartHost') }}</option>
          <option value="mdns">{{ t('multiroom.autostartMdns') }}</option>
        </select>
      </label>
    </div>
    <p class="mt-2 text-xs text-slate-500">
      {{ t('multiroom.autostartNote') }}
    </p>
  </section>

  <!-- Serveur Snapcast local : le Pi diffuse aux autres pièces -->
  <section
    :aria-label="t('multiroom.serverTitle')"
    class="mt-4 rounded-lg border p-4"
    :class="mr.status?.server.running
      ? 'border-emerald-500/50 bg-emerald-500/10'
      : 'border-slate-800 bg-slate-900'"
  >
    <div class="flex items-center justify-between gap-4">
      <div class="min-w-0">
        <h2 class="text-base font-medium"
          :class="mr.status?.server.running ? 'text-emerald-200' : 'text-slate-200'">
          {{ t('multiroom.serverTitle') }}
        </h2>
        <p class="mt-1 text-xs text-slate-400">
          {{ mr.status?.server.running
            ? t('multiroom.serverRunning', { port: mr.status?.port ?? 1704 })
            : t('multiroom.serverStopped') }}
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
          {{ t('common.start') }}
        </button>
        <button
          v-if="mr.status?.server.running"
          type="button"
          class="rounded border border-slate-600 px-3 py-1.5 text-sm text-slate-200 hover:border-slate-400 disabled:opacity-50"
          :disabled="mr.loading"
          @click="mr.stopServer()"
        >
          {{ t('common.stop') }}
        </button>
      </div>
    </div>
    <p class="mt-2 text-xs text-slate-500">
      {{
        t('multiroom.serverNote', {
          share: mr.status?.sharing.port ?? 4953,
          port: mr.status?.port ?? 1704,
        })
      }}
    </p>
  </section>

  <!-- Mode partage : sources locales vers le snapserver -->
  <section :aria-label="t('multiroom.shareTitle')" class="mt-4 rounded-lg border border-slate-800 p-4">
    <div class="flex items-center justify-between gap-4">
      <div class="min-w-0">
        <h2 class="text-base font-medium text-slate-200">{{ t('multiroom.shareTitle') }}</h2>
        <p class="mt-1 text-xs text-slate-400">
          {{ t('multiroom.shareHint') }}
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
        {{ t('multiroom.shareToggle') }}
      </label>
    </div>
    <p class="mt-2 text-xs text-slate-500">
      <template v-if="mr.status?.server.running">
        {{ t('multiroom.sharePrereqLocal') }}
      </template>
      <template v-else>
        {{
          t('multiroom.sharePrereqRemote', {
            example: `tcp://0.0.0.0:${mr.status?.sharing.port ?? 4953}?name=PiOndes&mode=server&sampleformat=48000:16:2&codec=pcm`,
          })
        }}
      </template>
    </p>
  </section>
</template>
