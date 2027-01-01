<script setup lang="ts">
import { computed, ref } from 'vue'
import { useI18n } from 'vue-i18n'
import { useRouter } from 'vue-router'

import { fetchDsp, SOURCE_ORDER, type DspStatus, type SourceKind, type SourceStatus } from '@/api/client'
import { useSourcesStore } from '@/stores/sources'

const store = useSourcesStore()
const router = useRouter()
const { t, te } = useI18n({ useScope: 'global' })

/** État de l'égaliseur pour la pastille de la carte « Égaliseur DSP ». */
const dsp = ref<DspStatus | null>(null)
fetchDsp()
  .then((status) => (dsp.value = status))
  .catch(() => (dsp.value = null))

/**
 * Détail d'une source : le backend fournit un code d'état stable que le
 * front traduit via son catalogue (params inclus) ; à défaut, le texte
 * brut du serveur (toujours en français) reste affiché tel quel.
 */
function displayDetail(status: SourceStatus): string | null {
  if (status.code && te(`source.${status.code}`)) {
    return t(`source.${status.code}`, status.params ?? {})
  }
  return status.detail
}

const statusesByKind = computed(() => {
  const map = new Map<SourceKind, { available: boolean; detail: string | null }>()
  for (const status of store.statuses) {
    map.set(status.kind, { available: status.available, detail: displayDetail(status) })
  }
  return map
})

function selectSource(kind: SourceKind) {
  void store.setActiveSource(kind)
  if (kind === 'dab') void router.push('/dab')
  if (kind === 'fm') void router.push('/fm')
  if (kind === 'spotify') void router.push('/spotify')
  if (kind === 'radio') void router.push('/radio')
  if (kind === 'podcast') void router.push('/podcasts')
  if (kind === 'bluetooth') void router.push('/bluetooth')
  if (kind === 'multiroom') void router.push('/multiroom')
  if (kind === 'airplay') void router.push('/airplay')
  if (kind === 'cast') void router.push('/cast')
  if (kind === 'upnp') void router.push('/upnp')
}
</script>

<template>
  <div v-if="store.error" class="mb-4 rounded border border-red-500/50 bg-red-500/10 p-3 text-sm text-red-300">
    {{ store.error }}
  </div>

  <section :aria-label="t('home.sources')">
    <div class="grid grid-cols-1 gap-4 sm:grid-cols-2">
      <button
        v-for="kind in SOURCE_ORDER"
        :key="kind"
        type="button"
        class="rounded-lg border p-4 text-left transition"
        :class="
          store.activeSource === kind
            ? 'border-emerald-500 bg-emerald-500/10'
            : 'border-slate-800 bg-slate-900 hover:border-slate-600'
        "
        @click="selectSource(kind)"
      >
        <div class="flex items-center justify-between">
          <span class="text-base font-medium">{{ t(`home.labels.${kind}`) }}</span>
          <span
            class="rounded-full px-2 py-0.5 text-xs"
            :class="statusesByKind.get(kind)?.available ? 'bg-emerald-500/20 text-emerald-300' : 'bg-slate-700/50 text-slate-400'"
          >
            {{ statusesByKind.get(kind)?.available ? t('home.available') : t('home.unavailable') }}
          </span>
        </div>
        <p
          v-if="statusesByKind.get(kind)?.detail"
          class="mt-2 text-sm text-slate-400"
        >
          {{ statusesByKind.get(kind)?.detail }}
        </p>
      </button>
    </div>

    <!-- Égaliseur DSP : vue dédiée, pas une source. -->
    <RouterLink
      to="/dsp"
      class="mt-2 flex items-center justify-between rounded-lg border border-slate-800 bg-slate-900 p-4 transition hover:border-slate-600"
      :aria-label="t('home.dspCard')"
    >
      <div class="flex items-center gap-3">
        <svg viewBox="0 0 24 24" class="h-5 w-5 text-slate-400" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
          <path d="M6 20V10" /><path d="M12 20V4" /><path d="M18 20v-6" />
        </svg>
        <span class="text-base font-medium">{{ t('home.dspCard') }}</span>
      </div>
      <span
        class="rounded-full px-2 py-0.5 text-xs"
        :class="dsp?.active ? 'bg-emerald-500/20 text-emerald-300' : 'bg-slate-700/50 text-slate-400'"
      >
        {{ dsp?.active ? t('home.dspOn') : t('home.unavailable') }}
      </span>
    </RouterLink>

    <!-- Réveil : vue dédiée, pas une source. -->
    <RouterLink
      to="/alarms"
      class="mt-2 flex items-center justify-between rounded-lg border border-slate-800 bg-slate-900 p-4 transition hover:border-slate-600"
      :aria-label="t('alarm.title')"
    >
      <div class="flex items-center gap-3">
        <svg viewBox="0 0 24 24" class="h-5 w-5 text-slate-400" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
          <circle cx="12" cy="13" r="8" />
          <path d="M12 9v4l2 2" />
          <path d="M5 3 2 6" />
          <path d="m22 6-3-3" />
        </svg>
        <span class="text-base font-medium">{{ t('home.alarmCard') }}</span>
      </div>
      <svg viewBox="0 0 24 24" class="h-4 w-4 text-slate-500" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
        <path d="m9 18 6-6-6-6" />
      </svg>
    </RouterLink>
  </section>
</template>
