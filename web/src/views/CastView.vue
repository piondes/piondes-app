<script setup lang="ts">
import { computed, onMounted, onUnmounted, ref } from 'vue'
import { useI18n } from 'vue-i18n'

import {
  fetchCast,
  importCastCerts,
  installVibecast,
  stopCast,
  updateCast,
  type CastStatus,
} from '@/api/client'

const { t } = useI18n({ useScope: 'global' })
const status = ref<CastStatus | null>(null)
const error = ref<string | null>(null)
const pending = ref(false)
const installing = ref(false)
const deviceName = ref('')
const versionOutdated = computed(
  () => !!status.value?.installed_version && status.value.installed_version !== status.value.expected_version,
)
const senderGrace = ref(10)
const mediaGrace = ref(120)
const dmrIds = ref('')
const aliasEnabled = ref(true)
const certsInput = ref('')
const certsFile = ref<File | null>(null)
let pollTimer: ReturnType<typeof setInterval> | null = null

async function load() {
  try {
    status.value = await fetchCast()
    deviceName.value = status.value.device_name
    senderGrace.value = Math.round(status.value.sender_grace_secs)
    mediaGrace.value = Math.round(status.value.media_grace_secs)
    dmrIds.value = status.value.dmr_app_ids.join(', ')
    aliasEnabled.value = status.value.alias_enabled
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

function parseDmrIds(): string[] | null {
  const ids = dmrIds.value
    .split(',')
    .map((entry) => entry.trim())
    .filter((entry) => entry.length > 0)
  for (const id of ids) {
    if (!/^[0-9A-F]{8}$/.test(id)) return null
  }
  return ids
}

const advancedDirty = computed(() => {
  const current = status.value
  if (!current) return false
  return (
    Math.round(current.sender_grace_secs) !== senderGrace.value ||
    Math.round(current.media_grace_secs) !== mediaGrace.value ||
    current.dmr_app_ids.join(', ') !== (dmrIds.value.trim() || '') ||
    current.alias_enabled !== aliasEnabled.value
  )
})

function saveAdvanced() {
  if (!advancedDirty.value) return
  const ids = parseDmrIds()
  if (ids === null) {
    error.value = t('cast.advanced.idError')
    return
  }
  void apply({
    sender_grace_secs: senderGrace.value,
    media_grace_secs: mediaGrace.value,
    dmr_app_ids: ids,
    alias_enabled: aliasEnabled.value,
  })
}

async function apply(patch: {
  enabled?: boolean
  device_name?: string
  sender_grace_secs?: number
  media_grace_secs?: number
  dmr_app_ids?: string[]
  alias_enabled?: boolean
}) {
  pending.value = true
  try {
    status.value = await updateCast(patch)
    deviceName.value = status.value.device_name
    senderGrace.value = Math.round(status.value.sender_grace_secs)
    mediaGrace.value = Math.round(status.value.media_grace_secs)
    dmrIds.value = status.value.dmr_app_ids.join(', ')
    aliasEnabled.value = status.value.alias_enabled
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

async function onCertsFile(event: Event) {
  const file = (event.target as HTMLInputElement).files?.[0]
  if (!file) return
  certsFile.value = file
  certsInput.value = await file.text()
}

async function saveCerts() {
  const content = certsFile.value ? certsInput.value : certsInput.value.trim()
  if (!content) return
  pending.value = true
  try {
    await importCastCerts(content)
    certsInput.value = ''
    certsFile.value = null
    await load()
  } catch (err) {
    error.value = err instanceof Error ? err.message : String(err)
  } finally {
    pending.value = false
  }
}

async function install() {
  installing.value = true
  try {
    await installVibecast()
    await load()
  } catch (err) {
    error.value = err instanceof Error ? err.message : String(err)
  } finally {
    installing.value = false
  }
}

async function stopSession() {
  pending.value = true
  try {
    status.value = await stopCast()
    error.value = null
  } catch (err) {
    error.value = err instanceof Error ? err.message : String(err)
  } finally {
    pending.value = false
  }
}

function formatSeconds(value: number | null): string {
  if (value == null || !Number.isFinite(value)) return '–:––'
  const total = Math.floor(value)
  const minutes = Math.floor(total / 60)
  const seconds = total % 60
  return `${minutes}:${String(seconds).padStart(2, '0')}`
}
</script>

<template>
  <div v-if="error" class="mb-4 rounded border border-red-500/50 bg-red-500/10 p-3 text-sm text-red-300">
    {{ error }}
  </div>

  <section v-if="status" :aria-label="t('cast.title')" class="space-y-4">
    <!-- Lecture en cours (visible dès qu'une session existe, en tête) -->
    <div
      v-if="status.session"
      class="flex items-center gap-4 rounded-lg border border-emerald-700/50 bg-slate-900/50 p-4"
    >
      <img
        v-if="status.session.image_url"
        :src="status.session.image_url"
        alt=""
        class="h-16 w-16 rounded object-cover"
        referrerpolicy="no-referrer"
      >
      <div class="min-w-0 flex-1">
        <p class="truncate text-sm font-medium text-slate-100">{{ status.session.title }}</p>
        <p v-if="status.session.subtitle" class="truncate text-xs text-slate-400">
          {{ status.session.subtitle }}
        </p>
        <p class="mt-1 text-xs text-slate-500">
          {{ formatSeconds(status.session.position) }} / {{ formatSeconds(status.session.duration) }}
        </p>
      </div>
      <button
        type="button"
        class="shrink-0 rounded border border-slate-700 px-3 py-1.5 text-sm text-slate-200 transition hover:border-red-500 hover:text-red-300 disabled:opacity-50"
        :disabled="pending"
        @click="stopSession"
      >
        {{ t('cast.stop') }}
      </button>
    </div>

    <!-- État en direct (en tête, comme la session) -->
    <div class="rounded-lg border border-slate-800 bg-slate-900/50 p-4">
      <h3 class="text-sm font-medium text-slate-300">{{ t('cast.state') }}</h3>
      <p class="mt-2 text-sm" :class="status.session ? 'text-emerald-400' : 'text-slate-400'">
        <template v-if="status.session">{{ t('cast.playing') }}</template>
        <template v-else-if="!status.enabled">{{ t('cast.disabled') }}</template>
        <template v-else-if="!status.certs.present">{{ t('cast.noCerts') }}</template>
        <template v-else-if="status.certs.expired">{{ t('cast.certsExpired') }}</template>
        <template v-else-if="status.connected">{{ t('cast.waiting') }}</template>
        <template v-else-if="status.running">{{ t('cast.connecting') }}</template>
        <template v-else>{{ t('cast.starting') }}</template>
      </p>
      <p v-if="status.enabled" class="mt-1 text-xs text-slate-500">
        {{ t('cast.announcedAs') }} « {{ status.device_name }} »
      </p>
      <p
        v-if="status.installed_version"
        class="mt-1 text-xs"
        :class="versionOutdated ? 'text-amber-400' : 'text-slate-500'"
      >
        {{
          versionOutdated
            ? t('cast.version.outdated', { installed: status.installed_version, expected: status.expected_version })
            : t('cast.version.current', { version: status.installed_version })
        }}
      </p>
      <p v-if="versionOutdated" class="mt-1 text-xs text-slate-500">
        {{ t('cast.version.hint') }}
      </p>
    </div>

    <!-- Interrupteur principal -->
    <div class="flex items-center justify-between gap-4 rounded-lg border border-slate-800 bg-slate-900/50 p-4">
      <div>
        <h2 class="text-base font-medium">{{ t('cast.title') }}</h2>
        <p class="mt-1 text-sm text-slate-400">{{ t('cast.subtitle') }}</p>
      </div>
      <button
        type="button"
        class="relative h-7 w-12 shrink-0 rounded-full transition"
        :class="status.enabled ? 'bg-emerald-600' : 'bg-slate-700'"
        :aria-label="t('cast.toggle')"
        :disabled="pending"
        @click="apply({ enabled: !status.enabled })"
      >
        <span
          class="absolute top-1 h-5 w-5 rounded-full bg-white transition-all"
          :class="status.enabled ? 'left-6' : 'left-1'"
        ></span>
      </button>
    </div>

    <!-- Installation de vibecast, sans root -->
    <div
      v-if="!status.available"
      class="rounded-lg border border-slate-800 bg-slate-900/50 p-4"
    >
      <h3 class="text-sm font-medium text-slate-300">{{ t('cast.installTitle') }}</h3>
      <p class="mt-1 text-sm text-slate-400">{{ t('cast.installDetail') }}</p>
      <button
        type="button"
        class="mt-3 rounded bg-emerald-600 px-3 py-1.5 text-sm font-medium text-white transition hover:bg-emerald-500 disabled:opacity-50"
        :disabled="installing"
        @click="install"
      >
        {{ installing ? t('cast.installing') : t('cast.installButton') }}
      </button>
    </div>

    <template v-if="status.enabled">
      <!-- Nom annoncé -->
      <div class="rounded-lg border border-slate-800 bg-slate-900/50 p-4">
        <label for="cast-name" class="block text-sm font-medium text-slate-300">
          {{ t('cast.deviceName') }}
        </label>
        <div class="mt-2 flex gap-2">
          <input
            id="cast-name"
            v-model="deviceName"
            type="text"
            class="w-full rounded border border-slate-700 bg-slate-900 px-3 py-1.5 text-sm text-slate-100 focus:border-emerald-500 focus:outline-none"
            :placeholder="t('cast.namePlaceholder')"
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

      <!-- Appareils annoncés -->
      <div class="rounded-lg border border-slate-800 bg-slate-900/50 p-4">
        <h3 class="text-sm font-medium text-slate-300">{{ t('cast.devices.title') }}</h3>
        <p class="mt-1 text-sm text-slate-400">
          {{ t('cast.devices.detail', { name: deviceName || t('cast.devices.host') }) }}
        </p>
        <ul class="mt-2 list-disc pl-5 text-xs text-slate-400">
          <li>{{ t('cast.devices.primary') }}</li>
          <li>{{ t('cast.devices.alias') }}</li>
        </ul>
        <label class="mt-3 flex items-center gap-2 text-sm text-slate-300">
          <input
            v-model="aliasEnabled"
            type="checkbox"
            class="h-4 w-4 accent-emerald-600"
          >
          {{ t('cast.advanced.alias') }}
        </label>
        <p class="mt-1 text-xs text-slate-500">{{ t('cast.advanced.aliasHint') }}</p>
      </div>

      <!-- Réglages avancés -->
      <details class="rounded-lg border border-slate-800 bg-slate-900/50 p-4">
        <summary class="cursor-pointer text-sm font-medium text-slate-300">
          {{ t('cast.advanced.title') }}
        </summary>
        <div class="mt-3 flex flex-col gap-3">
          <div class="flex items-center gap-3">
            <label for="cast-sender-grace" class="w-48 text-xs text-slate-400">
              {{ t('cast.advanced.senderGrace') }}
            </label>
            <input
              id="cast-sender-grace"
              v-model.number="senderGrace"
              type="number"
              step="1"
              min="0"
              max="3600"
              class="w-24 rounded border border-slate-700 bg-slate-900 px-2 py-1 text-sm text-slate-100 focus:border-emerald-500 focus:outline-none"
            >
          </div>
          <div class="flex items-center gap-3">
            <label for="cast-media-grace" class="w-48 text-xs text-slate-400">
              {{ t('cast.advanced.mediaGrace') }}
            </label>
            <input
              id="cast-media-grace"
              v-model.number="mediaGrace"
              type="number"
              step="1"
              min="0"
              max="3600"
              class="w-24 rounded border border-slate-700 bg-slate-900 px-2 py-1 text-sm text-slate-100 focus:border-emerald-500 focus:outline-none"
            >
          </div>
          <div class="flex items-center gap-3">
            <label for="cast-dmr-ids" class="w-48 shrink-0 text-xs text-slate-400">
              {{ t('cast.advanced.dmrIds') }}
            </label>
            <input
              id="cast-dmr-ids"
              v-model="dmrIds"
              type="text"
              class="w-full rounded border border-slate-700 bg-slate-900 px-3 py-1.5 font-mono text-xs text-slate-100 focus:border-emerald-500 focus:outline-none"
              :placeholder="t('cast.advanced.dmrIdsPlaceholder')"
            >
          </div>
          <p class="text-xs text-slate-500">{{ t('cast.advanced.hint') }}</p>
          <button
            type="button"
            class="self-start rounded bg-emerald-600 px-3 py-1.5 text-sm font-medium text-white transition hover:bg-emerald-500 disabled:opacity-50"
            :disabled="!advancedDirty || pending"
            @click="saveAdvanced"
          >
            {{ t('common.save') }}
          </button>
        </div>
      </details>

      <!-- Certificats de device -->
      <div class="rounded-lg border border-slate-800 bg-slate-900/50 p-4">
        <h3 class="text-sm font-medium text-slate-300">{{ t('cast.certs.title') }}</h3>
        <p v-if="status.certs.present" class="mt-1 text-sm text-slate-400">
          <span v-if="status.certs.expired" class="text-red-400">{{ t('cast.certs.expired') }}</span>
          <template v-else>
            {{ t('cast.certs.covered') }} — {{ status.certs.windows }} {{ t('cast.certs.windows') }}<template v-if="status.certs.covered_until"> — {{ t('cast.certs.until') }} {{ status.certs.covered_until }}</template>
          </template>
        </p>
        <p v-else class="mt-1 text-sm text-amber-400">{{ t('cast.certs.missing') }}</p>
        <details class="mt-2">
          <summary class="cursor-pointer text-xs text-slate-500">{{ t('cast.certs.help') }}</summary>
          <p class="mt-2 text-xs text-slate-500">{{ t('cast.certs.helpDetail') }}</p>
        </details>
        <div class="mt-3 flex flex-col gap-2 sm:flex-row">
          <input
            type="file"
            accept="application/json,.json"
            class="text-xs text-slate-400"
            :aria-label="t('cast.certs.file')"
            @change="onCertsFile"
          >
          <textarea
            v-model="certsInput"
            rows="3"
            class="w-full rounded border border-slate-700 bg-slate-900 px-3 py-1.5 font-mono text-xs text-slate-100 focus:border-emerald-500 focus:outline-none"
            :placeholder="certsFile ? certsFile.name : t('cast.certs.placeholder')"
          />
          <button
            type="button"
            class="shrink-0 self-start rounded bg-emerald-600 px-3 py-1.5 text-sm font-medium text-white transition hover:bg-emerald-500 disabled:opacity-50"
            :disabled="pending || (!certsInput.trim() && !certsFile)"
            @click="saveCerts"
          >
            {{ t('cast.certs.import') }}
          </button>
        </div>
      </div>

    </template>
  </section>
</template>
