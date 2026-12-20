<script setup lang="ts">
import { computed, onMounted, onUnmounted, ref } from 'vue'
import { useI18n } from 'vue-i18n'

import { useBluetoothStore } from '@/stores/bluetooth'

const bt = useBluetoothStore()
const { t } = useI18n({ useScope: 'global' })
const deviceName = ref('')
let pollTimer: ReturnType<typeof setInterval> | null = null

onMounted(async () => {
  await bt.loadStatus()
  deviceName.value = bt.status?.alias ?? ''
  pollTimer = setInterval(() => {
    void bt.loadStatus()
  }, 5000)
})

onUnmounted(() => {
  if (pollTimer) clearInterval(pollTimer)
})

const nameDirty = computed(() => deviceName.value.trim() !== (bt.status?.alias ?? ''))

function saveName() {
  const name = deviceName.value.trim()
  if (!name || name === bt.status?.alias) return
  void bt.updateSettings({ name })
}

function toggleDiscoverable() {
  void bt.updateSettings({ discoverable: !bt.status?.discoverable })
}

function togglePairable() {
  void bt.updateSettings({ pairable: !bt.status?.pairable })
}
</script>

<template>
  <div v-if="bt.error" class="mb-4 rounded border border-red-500/50 bg-red-500/10 p-3 text-sm text-red-300">
    {{ bt.error }}
  </div>

  <div v-if="!bt.status?.adapter_present" class="rounded-lg border border-amber-500/50 bg-amber-500/10 p-4 text-sm text-amber-200">
    {{ t('bluetooth.noAdapter') }}
  </div>
  <div v-else-if="!bt.status?.powered" class="rounded-lg border border-amber-500/50 bg-amber-500/10 p-4 text-sm text-amber-200">
    {{ t('bluetooth.poweredOff') }}
  </div>

  <template v-else>
    <!-- Streaming en cours -->
    <section v-if="bt.status.streaming" :aria-label="t('bluetooth.streamingAria')" class="rounded-lg border border-emerald-500/50 bg-emerald-500/10 p-4">
      <div class="flex items-center justify-between gap-4">
        <div class="min-w-0">
          <h2 class="truncate text-base font-medium text-emerald-200">
            {{ bt.status.streaming.name }}
          </h2>
          <p class="mt-1 text-xs text-slate-400">
            {{ t('bluetooth.streaming') }}{{ bt.status.streaming.codec ? t('bluetooth.codec', { codec: bt.status.streaming.codec }) : '' }}
          </p>
        </div>
        <button
          v-if="bt.status.devices.some((d) => d.connected)"
          type="button"
          class="shrink-0 rounded border border-slate-600 px-3 py-1 text-sm text-slate-200 hover:border-slate-400 disabled:opacity-50"
          :disabled="bt.loading"
          @click="bt.disconnect(bt.status!.streaming!.address)"
        >
          {{ t('bluetooth.disconnectDevice') }}
        </button>
      </div>
    </section>

    <!-- Réglages de l'enceinte -->
    <section :aria-label="t('bluetooth.settingsTitle')" class="mt-4 rounded-lg border border-slate-800 p-4">
      <h2 class="mb-3 text-sm text-slate-400">{{ t('bluetooth.settingsTitle') }}</h2>
      <form class="flex flex-wrap items-center gap-3" @submit.prevent="saveName">
        <label for="bt-name" class="text-sm text-slate-300">{{ t('bluetooth.visibleName') }}</label>
        <input
          id="bt-name"
          v-model="deviceName"
          type="text"
          maxlength="60"
          class="min-w-48 flex-1 rounded border border-slate-700 bg-slate-900 px-3 py-1.5 text-sm text-slate-100 focus:border-emerald-500 focus:outline-none"
        />
        <button
          type="submit"
          class="rounded bg-emerald-600 px-3 py-1.5 text-sm font-medium text-white hover:bg-emerald-500 disabled:opacity-50"
          :disabled="bt.loading || !nameDirty"
        >
          {{ t('bluetooth.rename') }}
        </button>
      </form>
      <div class="mt-4 flex flex-wrap gap-6">
        <label class="flex items-center gap-2 text-sm text-slate-300">
          <input
            type="checkbox"
            class="h-4 w-4 accent-emerald-600"
            :checked="bt.status.discoverable"
            @change="toggleDiscoverable"
          />
          {{ t('bluetooth.discoverable') }}
        </label>
        <label class="flex items-center gap-2 text-sm text-slate-300">
          <input
            type="checkbox"
            class="h-4 w-4 accent-emerald-600"
            :checked="bt.status.pairable"
            @change="togglePairable"
          />
          {{ t('bluetooth.pairable') }}
        </label>
      </div>
      <p class="mt-2 text-xs text-slate-500">
        {{ t('bluetooth.hint') }}
      </p>
    </section>

    <!-- Appareils connus -->
    <section :aria-label="t('bluetooth.knownDevices')" class="mt-4">
      <h2 class="mb-2 text-sm text-slate-400">{{ t('bluetooth.devices', { count: bt.status.devices.length }) }}</h2>
      <div v-if="!bt.status.devices.length" class="rounded-lg border border-slate-800 bg-slate-900 p-6 text-center">
        <p class="text-sm text-slate-400">
          {{ t('bluetooth.noDevicesTitle') }}
        </p>
        <p class="mt-1 text-sm text-slate-500">
          {{ t('bluetooth.noDevicesHint') }}
        </p>
      </div>
      <ul v-else class="divide-y divide-slate-800 overflow-hidden rounded-lg border border-slate-800">
        <li
          v-for="device in bt.status.devices"
          :key="device.address"
          class="flex items-center justify-between gap-2 bg-slate-900 px-4 py-2"
          :class="{ 'bg-emerald-500/10': device.connected }"
        >
          <span class="min-w-0">
            <span class="block truncate text-sm">
              {{ device.name || device.address }}
            </span>
            <span class="block text-xs text-slate-500">
              {{ device.address }}
              <template v-if="device.connected">{{ t('bluetooth.connected') }}</template>
              <template v-if="bt.status.streaming?.address === device.address">{{ t('bluetooth.streamingNow') }}</template>
            </span>
          </span>
          <span class="flex shrink-0 items-center gap-2">
            <button
              type="button"
              class="rounded px-1.5 py-0.5 text-sm"
              :class="device.trusted ? 'text-amber-400' : 'text-slate-500 hover:text-amber-300'"
              :title="device.trusted ? t('bluetooth.trustRemove') : t('bluetooth.trustAdd')"
              @click="bt.setTrust(device.address, !device.trusted)"
            >
              {{ device.trusted ? '★' : '☆' }}
            </button>
            <button
              v-if="device.connected"
              type="button"
              class="rounded border border-slate-600 px-2 py-1 text-xs text-slate-200 hover:border-slate-400"
              @click="bt.disconnect(device.address)"
            >
              {{ t('bluetooth.disconnect') }}
            </button>
            <button
              type="button"
              class="rounded px-1.5 py-0.5 text-sm text-slate-500 hover:text-red-300"
              :title="t('bluetooth.forget')"
              @click="bt.forget(device.address)"
            >
              ×
            </button>
          </span>
        </li>
      </ul>
    </section>
  </template>
</template>
