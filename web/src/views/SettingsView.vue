<script setup lang="ts">
import { computed, onMounted, reactive, ref } from 'vue'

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

/** Identifiant d'outil (API /api/tools) associé à chaque champ de chemin. */
const FIELDS = [
  { id: 'welle_cli', key: 'welle_cli_path', label: 'welle-cli (radio DAB+)' },
  { id: 'soloist', key: 'soloist_path', label: 'soloist (Spotify)' },
  { id: 'snapclient', key: 'snapclient_path', label: 'snapclient (multiroom, client)' },
  { id: 'snapserver', key: 'snapserver_path', label: 'snapserver (multiroom, serveur local)' },
  { id: 'mpv', key: 'media_player_path', label: 'mpv (lecteur, radios internet et DAB+)' },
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

  <section aria-label="Réglages des outils" class="rounded-lg border border-slate-800 p-4">
    <h2 class="text-base font-medium text-slate-200">Chemins des outils externes</h2>
    <p class="mt-1 text-xs text-slate-400">
      Chemin absolu (p. ex. <code class="rounded bg-slate-800 px-1">/usr/bin/snapclient</code>) ou
      nom nu résolu via le PATH (p. ex. <code class="rounded bg-slate-800 px-1">snapclient</code>).
      Un outil introuvable grise sa source sur le menu principal.
    </p>
    <form class="mt-4 flex flex-col gap-4" @submit.prevent="save">
      <label v-for="field in FIELDS" :key="field.key" class="flex flex-col gap-1 text-sm text-slate-300">
        <span class="flex items-center gap-2">
          {{ field.label }}
          <span
            class="rounded-full px-2 py-0.5 text-xs"
            :class="tool(field.id)?.available
              ? 'bg-emerald-500/20 text-emerald-300'
              : 'bg-red-500/20 text-red-300'"
          >
            {{ tool(field.id)?.available ? 'Installé' : 'Introuvable' }}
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
          Enregistrer
        </button>
        <span v-if="saved" class="text-xs text-emerald-400">Réglages enregistrés</span>
      </div>
    </form>
  </section>

  <section aria-label="DAC et audio du Pi" class="mt-4 rounded-lg border border-slate-800 p-4">
    <h2 class="text-base font-medium text-slate-200">DAC et audio du Pi (config.txt)</h2>
    <p class="mt-1 text-xs text-slate-400">
      Règle l'overlay device-tree du DAC I2S et l'audio intégré dans
      <code class="rounded bg-slate-800 px-1">/boot/firmware/config.txt</code> :
      PiOndes ne modifie que son propre bloc (le reste du fichier est préservé, une sauvegarde
      <code class="rounded bg-slate-800 px-1">config.txt.piondes-bak</code> est créée).
      Les changements s'appliquent après un redémarrage du Pi.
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
        ? `Écriture impossible (${boot.detail ?? 'cause inconnue'}).`
        : 'config.txt est illisible sur ce système.' }}
      Relancez install/install.sh pour installer le helper sudo.
    </div>

    <form
      v-if="boot?.readable && boot?.writable"
      class="mt-4 flex flex-col gap-4"
      @submit.prevent="saveBoot"
    >
      <label class="flex flex-col gap-1 text-sm text-slate-300">
        DAC I2S (dtoverlay)
        <select
          v-model="dacOverlay"
          class="rounded border border-slate-700 bg-slate-900 px-3 py-1.5 text-sm text-slate-100 focus:border-emerald-500 focus:outline-none"
        >
          <option value="none">Aucun (audio HDMI/casque du Pi)</option>
          <option v-for="overlay in DAC_OVERLAYS" :key="overlay.value" :value="overlay.value">
            {{ overlay.label }}
          </option>
          <option value="custom">Autre (saisie libre)…</option>
        </select>
      </label>
      <label v-if="dacOverlay === 'custom'" class="flex flex-col gap-1 text-sm text-slate-300">
        Overlay(s) personnalisé(s)
        <input
          v-model="dacCustom"
          type="text"
          placeholder="hifiberry-dacplus ou liste séparée par des virgules"
          class="rounded border border-slate-700 bg-slate-900 px-3 py-1.5 font-mono text-sm text-slate-100 focus:border-emerald-500 focus:outline-none"
        />
      </label>
      <label class="flex items-center gap-2 text-sm text-slate-300">
        <input
          v-model="bootAudio"
          type="checkbox"
          class="h-4 w-4 accent-emerald-600"
        />
        Audio intégré (dtparam=audio=on) — à désactiver pour un DAC I2S
      </label>

      <p v-if="boot?.external_lines?.length" class="text-xs text-amber-400">
        Lignes présentes hors du bloc PiOndes (configurées manuellement, non gérées ici) :
        <code class="rounded bg-slate-800 px-1">{{ boot.external_lines.join(' ; ') }}</code>
      </p>

      <div class="flex items-center gap-3">
        <button
          type="submit"
          class="rounded bg-emerald-600 px-3 py-1.5 text-sm font-medium text-white hover:bg-emerald-500 disabled:opacity-50"
          :disabled="loading"
        >
          Appliquer
        </button>
        <span v-if="bootSaved" class="text-xs text-emerald-400">
          Enregistré — redémarrez le Pi pour appliquer (sudo reboot)
        </span>
      </div>
    </form>
  </section>

  <p class="mt-4 text-xs text-slate-500">
    La disponibilité est vérifiée par le serveur avec les chemins sauvegardés : elle se met à jour
    après « Enregistrer ». Les autres réglages (Soloist, Bluetooth, multiroom) restent dans leurs
    pages dédiées.
  </p>
</template>
