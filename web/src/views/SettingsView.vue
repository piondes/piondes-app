<script setup lang="ts">
import { computed, onMounted, reactive, ref } from 'vue'

import {
  fetchConfig,
  fetchTools,
  updateConfig,
  type AppConfig,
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

onMounted(async () => {
  await load()
})

async function load() {
  loading.value = true
  error.value = null
  try {
    const [config, toolList] = await Promise.all([fetchConfig(), fetchTools()])
    initial.value = config
    for (const field of FIELDS) {
      paths[field.key] = config[field.key]
    }
    tools.value = toolList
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

  <p class="mt-4 text-xs text-slate-500">
    La disponibilité est vérifiée par le serveur avec les chemins sauvegardés : elle se met à jour
    après « Enregistrer ». Les autres réglages (Soloist, Bluetooth, multiroom) restent dans leurs
    pages dédiées.
  </p>
</template>
