<script setup lang="ts">
import { computed, onMounted, onUnmounted, ref } from 'vue'
import { useI18n } from 'vue-i18n'

import { fetchUpnp, stopUpnp, updateUpnp, type UpnpStatus } from '@/api/client'

const { t } = useI18n({ useScope: 'global' })
const status = ref<UpnpStatus | null>(null)
const error = ref<string | null>(null)
const pending = ref(false)
const deviceName = ref('')
let pollTimer: ReturnType<typeof setInterval> | null = null

async function load() {
  try {
    status.value = await fetchUpnp()
    deviceName.value = status.value.device_name
    error.value = null
  } catch (err) {
    error.value = err instanceof Error ? err.message : String(err)
  }
}

onMounted(async () => {
  await load()
  pollTimer = setInterval(() => {
    void load()
  }, 5000)
})

onUnmounted(() => {
  if (pollTimer) clearInterval(pollTimer)
})

async function apply(patch: { enabled?: boolean; device_name?: string }) {
  pending.value = true
  try {
    status.value = await updateUpnp(patch)
    deviceName.value = status.value.device_name
    error.value = null
  } catch (err) {
    error.value = err instanceof Error ? err.message : String(err)
  } finally {
    pending.value = false
  }
}

const nameDirty = computed(() => deviceName.value.trim() !== (status.value?.device_name ?? ''))

function saveName() {
  const name = deviceName.value.trim()
  if (!nameDirty.value) return
  void apply({ device_name: name })
}

async function stopPlayback() {
  pending.value = true
  try {
    status.value = await stopUpnp()
    error.value = null
  } catch (err) {
    error.value = err instanceof Error ? err.message : String(err)
  } finally {
    pending.value = false
  }
}

const playing = computed(
  () => status.value?.transport === 'PLAYING' || status.value?.transport === 'PAUSED_PLAYBACK',
)
</script>

<template>
  <div v-if="error" class="mb-4 rounded border border-red-500/50 bg-red-500/10 p-3 text-sm text-red-300">
    {{ error }}
  </div>

  <section v-if="status" :aria-label="t('upnp.title')" class="space-y-4">
    <!-- Lecture en cours (visible dès qu'un média existe, en tête) -->
    <div
      v-if="status.title || status.uri"
      class="flex items-center gap-4 rounded-lg border border-emerald-700/50 bg-slate-900/50 p-4"
    >
      <div class="min-w-0 flex-1">
        <p class="truncate text-sm font-medium text-slate-100">{{ status.title ?? status.uri }}</p>
        <p v-if="status.artist || status.album" class="truncate text-xs text-slate-400">
          <template v-if="status.artist">{{ status.artist }}</template>
          <template v-if="status.artist && status.album"> — </template>
          <template v-if="status.album">{{ status.album }}</template>
        </p>
        <p class="mt-1 text-xs text-slate-500">
          {{
            status.transport === 'PAUSED_PLAYBACK'
              ? t('upnp.paused')
              : status.transport === 'PLAYING'
                ? t('upnp.playing')
                : status.transport
          }}
        </p>
      </div>
      <button
        type="button"
        class="shrink-0 rounded border border-slate-700 px-3 py-1.5 text-sm text-slate-200 transition hover:border-red-500 hover:text-red-300 disabled:opacity-50"
        :disabled="pending || !playing"
        @click="stopPlayback"
      >
        {{ t('upnp.stop') }}
      </button>
    </div>

    <!-- État en direct -->
    <div class="rounded-lg border border-slate-800 bg-slate-900/50 p-4">
      <h3 class="text-sm font-medium text-slate-300">{{ t('upnp.state') }}</h3>
      <p class="mt-2 text-sm" :class="playing ? 'text-emerald-400' : 'text-slate-400'">
        <template v-if="playing">{{ t('upnp.streaming') }}</template>
        <template v-else-if="!status.enabled">{{ t('upnp.disabled') }}</template>
        <template v-else-if="status.port_busy">{{ t('upnp.portBusy', { port: status.port }) }}</template>
        <template v-else-if="status.transport === 'TRANSITIONING'">{{ t('upnp.starting') }}</template>
        <template v-else>{{ t('upnp.waiting') }}</template>
      </p>
      <p v-if="status.error" class="mt-1 text-xs text-red-400">{{ status.error }}</p>
      <p
        v-if="status.enabled && !status.ssdp_healthy"
        class="mt-1 text-xs text-amber-400"
      >
        {{ t('upnp.ssdpDegraded') }}
      </p>
      <p v-if="status.enabled && !status.port_busy" class="mt-1 text-xs text-slate-500">
        {{ t('upnp.announcedAs') }} « {{ status.device_name }} » —
        {{ t('upnp.listeningOn', { port: status.port }) }}
      </p>
      <p v-if="status.enabled" class="mt-1 text-xs text-slate-500">
        {{ t('upnp.subscribers', { count: status.subscribers }) }}
      </p>
    </div>

    <!-- Interrupteur principal -->
    <div class="flex items-center justify-between gap-4 rounded-lg border border-slate-800 bg-slate-900/50 p-4">
      <div>
        <h2 class="text-base font-medium">{{ t('upnp.title') }}</h2>
        <p class="mt-1 text-sm text-slate-400">{{ t('upnp.subtitle') }}</p>
      </div>
      <button
        type="button"
        class="relative h-7 w-12 shrink-0 rounded-full transition"
        :class="status.enabled ? 'bg-emerald-600' : 'bg-slate-700'"
        :aria-label="t('upnp.toggle')"
        :disabled="pending"
        @click="apply({ enabled: !status.enabled })"
      >
        <span
          class="absolute top-1 h-5 w-5 rounded-full bg-white transition-all"
          :class="status.enabled ? 'left-6' : 'left-1'"
        ></span>
      </button>
    </div>

    <!-- Nom annoncé -->
    <div v-if="status.enabled" class="rounded-lg border border-slate-800 bg-slate-900/50 p-4">
      <label for="upnp-name" class="block text-sm font-medium text-slate-300">
        {{ t('upnp.deviceName') }}
      </label>
      <div class="mt-2 flex gap-2">
        <input
          id="upnp-name"
          v-model="deviceName"
          type="text"
          class="w-full rounded border border-slate-700 bg-slate-900 px-3 py-1.5 text-sm text-slate-100 focus:border-emerald-500 focus:outline-none"
          :placeholder="t('upnp.namePlaceholder')"
        >
        <button
          type="button"
          class="shrink-0 rounded bg-emerald-600 px-3 py-1.5 text-sm font-medium text-white transition hover:bg-emerald-500 disabled:opacity-50"
          :disabled="!nameDirty || pending"
          @click="saveName"
        >
          {{ t('common.save') }}
        </button>
      </div>
    </div>

    <!-- Aide : applications compatibles -->
    <div v-if="status.enabled" class="rounded-lg border border-slate-800 bg-slate-900/50 p-4">
      <h3 class="text-sm font-medium text-slate-300">{{ t('upnp.apps.title') }}</h3>
      <p class="mt-1 text-sm text-slate-400">{{ t('upnp.apps.detail') }}</p>
      <ul class="mt-2 list-disc pl-5 text-xs text-slate-400">
        <li>{{ t('upnp.apps.android') }}</li>
        <li>{{ t('upnp.apps.windows') }}</li>
        <li>{{ t('upnp.apps.other') }}</li>
      </ul>
    </div>
  </section>
</template>
