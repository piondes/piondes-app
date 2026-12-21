<script setup lang="ts">
import { computed, onMounted, reactive, ref } from 'vue'
import { useI18n } from 'vue-i18n'

import {
  fetchBootConfig,
  fetchConfig,
  fetchTools,
  updateBootConfig,
  updateConfig,
  type AppConfig,
  type BootConfigStatus,
  type ToolStatus,
} from '@/api/client'

const { t } = useI18n({ useScope: 'global' })

/** Identifiant d'outil (API /api/tools) associé à chaque champ de chemin.
 * Le libellé affiché vient du catalogue i18n (settings.toolNames.<id>). */
const FIELDS = [
  { id: 'welle_cli', key: 'welle_cli_path' },
  { id: 'soloist', key: 'soloist_path' },
  { id: 'snapclient', key: 'snapclient_path' },
  { id: 'snapserver', key: 'snapserver_path' },
  { id: 'mpv', key: 'media_player_path' },
] as const

type PathKey = (typeof FIELDS)[number]['key']

const paths = reactive<Record<PathKey, string>>({
  welle_cli_path: '',
  soloist_path: '',
  snapclient_path: '',
  snapserver_path: '',
  media_player_path: '',
})
const initial = ref<AppConfig | null>(null)
const tools = ref<ToolStatus[]>([])
const loading = ref(false)
const error = ref<string | null>(null)
const saved = ref(false)

/** Serveur MCP (assistant IA) : activable ici, persisté côté serveur. */
const mcpEnabled = ref(false)
const mcpSaving = ref(false)
const mcpSaved = ref(false)

/** Emplacement du Pi dans la maison (identification pour les assistants IA). */
const location = ref('')
const locationSaved = ref(false)

async function saveLocation() {
  loading.value = true
  error.value = null
  locationSaved.value = false
  try {
    const config = await updateConfig({ device_location: location.value.trim() })
    location.value = config.device_location
    locationSaved.value = true
  } catch (err) {
    error.value = err instanceof Error ? err.message : String(err)
  } finally {
    loading.value = false
  }
}

async function toggleMcp() {
  mcpSaving.value = true
  mcpSaved.value = false
  error.value = null
  try {
    const config = await updateConfig({ mcp_enabled: mcpEnabled.value })
    mcpEnabled.value = config.mcp_enabled
    mcpSaved.value = true
  } catch (err) {
    // Retour à l'état serveur en cas d'échec.
    mcpEnabled.value = !mcpEnabled.value
    error.value = err instanceof Error ? err.message : String(err)
  } finally {
    mcpSaving.value = false
  }
}

/** Overlays DAC I2S courants (Raspberry Pi OS Trixie). */
const DAC_OVERLAYS = [
  { value: 'hifiberry-dac', label: 'HiFiBerry DAC' },
  { value: 'hifiberry-dacplus', label: 'HiFiBerry DAC+' },
  { value: 'hifiberry-dacplusadc', label: 'HiFiBerry DAC+ ADC' },
  { value: 'hifiberry-dacplusdsp', label: 'HiFiBerry DAC+ DSP' },
  { value: 'hifiberry-digi', label: 'HiFiBerry Digi (S/PDIF)' },
  { value: 'hifiberry-digi-pro', label: 'HiFiBerry Digi+ Pro' },
  { value: 'iqaudio-dac', label: 'IQaudio DAC' },
  { value: 'iqaudio-dacplus', label: 'IQaudio DAC+' },
  { value: 'iqaudio-digi', label: 'IQaudio Digi' },
  { value: 'allo-boss-dac', label: 'Allo BOSS DAC' },
  { value: 'allo-piano-dac', label: 'Allo Piano DAC' },
  { value: 'adafruit-max98357a', label: 'MAX98357A (Adafruit)' },
] as const

const boot = ref<BootConfigStatus | null>(null)
const bootError = ref<string | null>(null)
const bootAudio = ref(true)
const dacOverlay = ref('none')
const dacCustom = ref('')
const bootSaved = ref(false)

/** Sélection courante du bloc DAC, déduite de l'état géré par le serveur. */
function applyBootToForm(status: BootConfigStatus) {
  boot.value = status
  bootAudio.value = status.audio
  const overlays = status.overlays
  if (overlays.length === 0) {
    dacOverlay.value = 'none'
    dacCustom.value = ''
  } else if (overlays.length === 1 && DAC_OVERLAYS.some((o) => o.value === overlays[0])) {
    dacOverlay.value = overlays[0] ?? 'none'
    dacCustom.value = ''
  } else {
    dacOverlay.value = 'custom'
    dacCustom.value = overlays.join(', ')
  }
}

const dacOverlayValue = computed(() => {
  if (dacOverlay.value === 'none') return []
  if (dacOverlay.value === 'custom') {
    return dacCustom.value
      .split(',')
      .map((entry) => entry.trim().replace(/^dtoverlay=/, ''))
      .filter((entry) => entry.length > 0)
  }
  return [dacOverlay.value]
})

async function saveBoot() {
  loading.value = true
  bootError.value = null
  bootSaved.value = false
  try {
    applyBootToForm(
      await updateBootConfig({
        audio: bootAudio.value,
        overlays: dacOverlayValue.value,
      }),
    )
    bootSaved.value = true
  } catch (err) {
    bootError.value = err instanceof Error ? err.message : String(err)
  } finally {
    loading.value = false
  }
}

onMounted(async () => {
  await load()
})

async function load() {
  loading.value = true
  error.value = null
  try {
    const [config, toolList, bootStatus] = await Promise.all([
      fetchConfig(),
      fetchTools(),
      fetchBootConfig(),
    ])
    initial.value = config
    for (const field of FIELDS) {
      paths[field.key] = config[field.key]
    }
    mcpEnabled.value = config.mcp_enabled
    location.value = config.device_location
    tools.value = toolList
    applyBootToForm(bootStatus)
  } catch (err) {
    error.value = err instanceof Error ? err.message : String(err)
  } finally {
    loading.value = false
  }
}

const dirty = computed(() =>
  FIELDS.some((field) => paths[field.key].trim() !== initial.value?.[field.key]),
)

/** État de l'outil tel que validé par le serveur (chemins sauvegardés). */
function tool(id: string): ToolStatus | undefined {
  return tools.value.find((entry) => entry.id === id)
}

async function save() {
  loading.value = true
  error.value = null
  saved.value = false
  try {
    const patch: Partial<Record<PathKey, string>> = {}
    for (const field of FIELDS) {
      patch[field.key] = paths[field.key].trim()
    }
    await updateConfig(patch)
    // La disponibilité est recalculée côté serveur avec les nouveaux
    // chemins : on la rafraîchit immédiatement.
    tools.value = await fetchTools()
    saved.value = true
  } catch (err) {
    error.value = err instanceof Error ? err.message : String(err)
  } finally {
    loading.value = false
  }
}
</script>

<template>
  <div v-if="error" class="mb-4 rounded border border-red-500/50 bg-red-500/10 p-3 text-sm text-red-300">
    {{ error }}
  </div>

  <section :aria-label="t('settings.pathsTitle')" class="rounded-lg border border-slate-800 p-4">
    <h2 class="text-base font-medium text-slate-200">{{ t('settings.pathsTitle') }}</h2>
    <p class="mt-1 text-xs text-slate-400">
      {{ t('settings.pathsHint', { absolute: '/usr/bin/snapclient', bare: 'snapclient' }) }}
    </p>
    <form class="mt-4 flex flex-col gap-4" @submit.prevent="save">
      <label v-for="field in FIELDS" :key="field.key" class="flex flex-col gap-1 text-sm text-slate-300">
        <span class="flex items-center gap-2">
          {{ t(`settings.toolNames.${field.id}`) }}
          <span
            class="rounded-full px-2 py-0.5 text-xs"
            :class="tool(field.id)?.available
              ? 'bg-emerald-500/20 text-emerald-300'
              : 'bg-red-500/20 text-red-300'"
          >
            {{ tool(field.id)?.available ? t('settings.installed') : t('settings.missing') }}
          </span>
        </span>
        <input
          v-model="paths[field.key]"
          type="text"
          class="rounded border border-slate-700 bg-slate-900 px-3 py-1.5 font-mono text-sm text-slate-100 focus:border-emerald-500 focus:outline-none"
        />
      </label>
      <div class="flex items-center gap-3">
        <button
          type="submit"
          class="rounded bg-emerald-600 px-3 py-1.5 text-sm font-medium text-white hover:bg-emerald-500 disabled:opacity-50"
          :disabled="loading || !dirty"
        >
          {{ t('common.save') }}
        </button>
        <span v-if="saved" class="text-xs text-emerald-400">{{ t('settings.savedNote') }}</span>
      </div>
    </form>
  </section>

  <section :aria-label="t('settings.bootTitle')" class="mt-4 rounded-lg border border-slate-800 p-4">
    <h2 class="text-base font-medium text-slate-200">{{ t('settings.bootTitle') }}</h2>
    <p class="mt-1 text-xs text-slate-400">
      {{ t('settings.bootHint', { file: '/boot/firmware/config.txt', backup: 'config.txt.piondes-bak' }) }}
    </p>

    <div
      v-if="bootError"
      class="mt-3 rounded border border-red-500/50 bg-red-500/10 p-3 text-sm text-red-300"
    >
      {{ bootError }}
    </div>
    <div
      v-else-if="boot && (!boot.readable || !boot.writable)"
      class="mt-3 rounded border border-amber-500/50 bg-amber-500/10 p-3 text-sm text-amber-300"
    >
      {{ boot.readable
        ? t('settings.writeImpossible', { detail: boot.detail ?? '?' })
        : t('settings.unreadable') }}
      {{ t('settings.reinstallHelper') }}
    </div>

    <form
      v-if="boot?.readable && boot?.writable"
      class="mt-4 flex flex-col gap-4"
      @submit.prevent="saveBoot"
    >
      <label class="flex flex-col gap-1 text-sm text-slate-300">
        {{ t('settings.dacLabel') }}
        <select
          v-model="dacOverlay"
          class="rounded border border-slate-700 bg-slate-900 px-3 py-1.5 text-sm text-slate-100 focus:border-emerald-500 focus:outline-none"
        >
          <option value="none">{{ t('settings.noDac') }}</option>
          <option v-for="overlay in DAC_OVERLAYS" :key="overlay.value" :value="overlay.value">
            {{ overlay.label }}
          </option>
          <option value="custom">{{ t('settings.customOverlay') }}</option>
        </select>
      </label>
      <label v-if="dacOverlay === 'custom'" class="flex flex-col gap-1 text-sm text-slate-300">
        {{ t('settings.customLabel') }}
        <input
          v-model="dacCustom"
          type="text"
          :placeholder="t('settings.customPlaceholder')"
          class="rounded border border-slate-700 bg-slate-900 px-3 py-1.5 font-mono text-sm text-slate-100 focus:border-emerald-500 focus:outline-none"
        />
      </label>
      <label class="flex items-center gap-2 text-sm text-slate-300">
        <input
          v-model="bootAudio"
          type="checkbox"
          class="h-4 w-4 accent-emerald-600"
        />
        {{ t('settings.onboardAudio') }}
      </label>

      <p v-if="boot?.external_lines?.length" class="text-xs text-amber-400">
        {{ t('settings.externalLines') }}
        <code class="rounded bg-slate-800 px-1">{{ boot.external_lines.join(' ; ') }}</code>
      </p>

      <div class="flex items-center gap-3">
        <button
          type="submit"
          class="rounded bg-emerald-600 px-3 py-1.5 text-sm font-medium text-white hover:bg-emerald-500 disabled:opacity-50"
          :disabled="loading"
        >
          {{ t('settings.apply') }}
        </button>
        <span v-if="bootSaved" class="text-xs text-emerald-400">
          {{ t('settings.rebootNote') }}
        </span>
      </div>
    </form>
  </section>

  <section :aria-label="t('settings.locationTitle')" class="mt-4 rounded-lg border border-slate-800 p-4">
    <h2 class="text-base font-medium text-slate-200">{{ t('settings.locationTitle') }}</h2>
    <p class="mt-1 text-xs text-slate-400">
      {{ t('settings.locationHint') }}
    </p>
    <form class="mt-4 flex flex-col gap-3" @submit.prevent="saveLocation">
      <label class="flex flex-col gap-1 text-sm text-slate-300">
        {{ t('settings.locationLabel') }}
        <input
          v-model="location"
          type="text"
          :placeholder="t('settings.locationPlaceholder')"
          class="rounded border border-slate-700 bg-slate-900 px-3 py-1.5 text-sm text-slate-100 focus:border-emerald-500 focus:outline-none"
        />
      </label>
      <div class="flex items-center gap-3">
        <button
          type="submit"
          class="rounded bg-emerald-600 px-3 py-1.5 text-sm font-medium text-white hover:bg-emerald-500 disabled:opacity-50"
          :disabled="loading"
        >
          {{ t('settings.apply') }}
        </button>
        <span v-if="locationSaved" class="text-xs text-emerald-400">
          {{ t('settings.savedNote') }}
        </span>
      </div>
    </form>
  </section>

  <section :aria-label="t('settings.mcpTitle')" class="mt-4 rounded-lg border border-slate-800 p-4">
    <h2 class="text-base font-medium text-slate-200">{{ t('settings.mcpTitle') }}</h2>
    <p class="mt-1 text-xs text-slate-400">
      {{ t('settings.mcpHint') }}
    </p>
    <label class="mt-4 flex items-center gap-2 text-sm text-slate-300">
      <input
        v-model="mcpEnabled"
        type="checkbox"
        class="h-4 w-4 accent-emerald-600"
        :disabled="mcpSaving"
        @change="toggleMcp"
      />
      {{ t('settings.mcpLabel') }}
    </label>
    <p v-if="mcpEnabled" class="mt-2 font-mono text-xs text-slate-500">
      POST /mcp (MCP, streamable HTTP)
    </p>
    <span v-if="mcpSaved" class="ml-2 text-xs text-emerald-400">
      {{ t('settings.savedNote') }}
    </span>
  </section>

  <p class="mt-4 text-xs text-slate-500">
    {{ t('settings.otherNote') }}
  </p>
</template>
