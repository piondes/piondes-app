<script setup lang="ts">
import { computed, onMounted, onUnmounted, ref } from 'vue'
import { useI18n } from 'vue-i18n'

import { fetchAirplay, updateAirplay, type AirplayStatus } from '@/api/client'

const { t } = useI18n({ useScope: 'global' })
const status = ref<AirplayStatus | null>(null)
const error = ref<string | null>(null)
const pending = ref(false)
const deviceName = ref('')
let pollTimer: ReturnType<typeof setInterval> | null = null

async function load() {
  try {
    status.value = await fetchAirplay()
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
    status.value = await updateAirplay(patch)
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
</script>

<template>
  <div v-if="error" class="mb-4 rounded border border-red-500/50 bg-red-500/10 p-3 text-sm text-red-300">
    {{ error }}
  </div>

  <section v-if="status" :aria-label="t('airplay.title')" class="space-y-4">
    <!-- Interrupteur principal -->
    <div class="flex items-center justify-between gap-4 rounded-lg border border-slate-800 bg-slate-900/50 p-4">
      <div>
        <h2 class="text-base font-medium">{{ t('airplay.title') }}</h2>
        <p class="mt-1 text-sm text-slate-400">{{ t('airplay.subtitle') }}</p>
      </div>
      <button
        type="button"
        class="relative h-7 w-12 shrink-0 rounded-full transition"
        :class="status.enabled ? 'bg-emerald-600' : 'bg-slate-700'"
        :aria-label="t('airplay.toggle')"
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
      <label for="airplay-name" class="block text-sm font-medium text-slate-300">
        {{ t('airplay.deviceName') }}
      </label>
      <div class="mt-2 flex gap-2">
        <input
          id="airplay-name"
          v-model="deviceName"
          type="text"
          class="w-full rounded border border-slate-700 bg-slate-900 px-3 py-1.5 text-sm text-slate-100 focus:border-emerald-500 focus:outline-none"
          :placeholder="t('airplay.namePlaceholder')"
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

    <!-- État en direct -->
    <div class="rounded-lg border border-slate-800 bg-slate-900/50 p-4">
      <h3 class="text-sm font-medium text-slate-300">{{ t('airplay.state') }}</h3>
      <p class="mt-2 text-sm" :class="status.streaming ? 'text-emerald-400' : 'text-slate-400'">
        <template v-if="status.streaming">{{ t('airplay.streaming') }}</template>
        <template v-else-if="status.running">{{ t('airplay.waiting') }}</template>
        <template v-else-if="status.available">{{ t('airplay.starting') }}</template>
        <template v-else>{{ t('airplay.missing') }}</template>
      </p>
      <p class="mt-1 text-xs text-slate-500">
        {{ t('airplay.announcedAs') }} « {{ status.device_name }} »
      </p>
    </div>
  </section>
</template>
