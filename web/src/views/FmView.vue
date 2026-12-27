<script setup lang="ts">
import { computed, onMounted, onUnmounted, ref, watch } from 'vue'
import { useI18n } from 'vue-i18n'

import { useFmStore } from '@/stores/fm'

const fm = useFmStore()
const { t } = useI18n({ useScope: 'global' })
let pollTimer: ReturnType<typeof setInterval> | null = null

/** Fréquence saisie : suit la réception en cours, puis s'en détache. */
const freqInput = ref<string>('')

onMounted(async () => {
  await fm.loadStatus()
  await fm.loadScan()
  await fm.loadPresets()
  freqInput.value = (fm.status?.freq_mhz ?? 98.5).toFixed(1)
  // Rafraîchit la réception (RDS : PS, RadioText) toutes les 2,5 s —
  // le RadioText évolue au fil des titres — et la progression du scan.
  pollTimer = setInterval(() => {
    void fm.loadStatus()
    if (fm.scanning) void fm.loadScan()
  }, 2500)
})

onUnmounted(() => {
  if (pollTimer) clearInterval(pollTimer)
})

/** Un changement de réception recentre la saisie (arrêt → dernière fréquence). */
watch(
  () => fm.status?.freq_mhz,
  (value) => {
    if (value !== undefined) freqInput.value = value.toFixed(1)
  },
)

/** Fréquence saisie, valide et dans la bande ; null sinon. */
const freqMhz = computed<number | null>(() => {
  const parsed = Number.parseFloat(freqInput.value)
  if (!Number.isFinite(parsed)) return null
  const rounded = Math.round(parsed * 10) / 10
  if (rounded < 87.5 || rounded > 108) return null
  return rounded
})

function tune() {
  if (freqMhz.value !== null) void fm.start(freqMhz.value)
}

/** Nom saisi pour mémoriser la fréquence courante en preset. */
const presetName = ref('')

function savePreset() {
  const freq = freqMhz.value
  if (freq === null || !presetName.value.trim()) return
  void fm.addPreset(presetName.value.trim(), freq)
  presetName.value = ''
}

function isPlaying(preset: { name: string; freq_mhz: number }): boolean {
  return fm.running && fm.status?.freq_mhz === preset.freq_mhz
}

function isPlayingFreq(freqMhz: number): boolean {
  return fm.running && fm.status?.freq_mhz === freqMhz
}

/** Affichage du PS : le nom du programme RDS, sinon la fréquence. */
const stationName = computed(() => {
  const status = fm.status
  if (!status) return ''
  return status.rds.ps ?? `${status.freq_mhz.toFixed(1)} MHz`
})
</script>

<template>
  <div v-if="fm.error" class="mb-4 rounded border border-red-500/50 bg-red-500/10 p-3 text-sm text-red-300">
    {{ fm.error }}
  </div>

  <!-- Réception en cours -->
  <section v-if="fm.status?.running" :aria-label="t('fm.nowPlaying')" class="rounded-lg border border-emerald-500/50 bg-emerald-500/10 p-4">
    <div class="flex items-center justify-between gap-4">
      <div class="min-w-0">
        <div class="flex items-baseline gap-3">
          <h2 class="truncate text-2xl font-semibold tabular-nums text-emerald-200">
            {{ fm.status.freq_mhz.toFixed(1) }}
            <span class="text-base font-normal text-emerald-400/80">MHz</span>
          </h2>
          <span
            v-if="fm.status.stereo"
            class="rounded-full border border-emerald-400/50 px-2 py-0.5 text-xs text-emerald-300"
          >
            {{ t('fm.stereo') }}
          </span>
          <span v-else class="text-xs text-emerald-400/60">{{ t('fm.mono') }}</span>
        </div>
        <p class="mt-1 truncate text-base font-medium text-emerald-100">{{ stationName }}</p>
        <p v-if="fm.status.rds.radiotext" class="mt-1 truncate text-sm text-slate-300">
          {{ fm.status.rds.radiotext }}
        </p>
        <p v-if="fm.status.rds.prog_type" class="mt-1 text-xs text-slate-400">
          {{ fm.status.rds.prog_type }}
        </p>
      </div>
      <button
        type="button"
        class="shrink-0 rounded border border-slate-600 px-3 py-1 text-sm text-slate-200 hover:border-slate-400 disabled:opacity-50"
        :disabled="fm.loading"
        @click="fm.stop()"
      >
        {{ t('common.stop') }}
      </button>
    </div>
  </section>

  <!-- Accordage -->
  <section :aria-label="t('fm.tuning')" class="mt-4 rounded-lg border border-slate-800 bg-slate-900 p-4">
    <div class="flex flex-wrap items-end gap-3">
      <label class="flex flex-col gap-1 text-sm text-slate-300">
        {{ t('fm.frequency') }}
        <input
          v-model="freqInput"
          type="number"
          min="87.5"
          max="108"
          step="0.1"
          inputmode="decimal"
          class="w-28 rounded border border-slate-700 bg-slate-800 px-2 py-1 text-slate-100 tabular-nums focus:border-emerald-500 focus:outline-none"
        />
      </label>
      <button
        type="button"
        class="rounded bg-emerald-600 px-3 py-1 text-sm font-medium text-white hover:bg-emerald-500 disabled:opacity-50"
        :disabled="fm.loading || freqMhz === null"
        @click="tune()"
      >
        {{ fm.running ? t('fm.retune') : t('common.listen') }}
      </button>
      <span class="flex overflow-hidden rounded border border-slate-600">
        <button
          type="button"
          class="px-2 py-1 text-sm text-slate-200 hover:bg-slate-700 disabled:opacity-50"
          :title="t('fm.seekPrev')"
          :disabled="fm.loading || fm.scanning"
          @click="fm.seek(false)"
        >
          ▼
        </button>
        <button
          type="button"
          class="border-l border-slate-600 px-2 py-1 text-sm text-slate-200 hover:bg-slate-700 disabled:opacity-50"
          :title="t('fm.seekNext')"
          :disabled="fm.loading || fm.scanning"
          @click="fm.seek(true)"
        >
          ▲
        </button>
      </span>
      <span v-if="freqMhz === null" class="text-xs text-amber-400">{{ t('fm.frequencyInvalid') }}</span>
    </div>
    <p v-if="fm.status && !fm.status.rds_available" class="mt-3 flex flex-wrap items-center gap-2 text-xs text-slate-500">
      <span>{{ t('fm.rdsUnavailable') }}</span>
      <button
        type="button"
        class="rounded border border-slate-600 px-2 py-0.5 text-xs text-slate-200 hover:border-slate-400 disabled:opacity-50"
        :disabled="fm.installing"
        @click="fm.installRedsea()"
      >
        {{ fm.installing ? t('common.loading') : t('fm.installRedsea') }}
      </button>
    </p>
  </section>

  <!-- Scan de bande -->
  <section :aria-label="t('fm.scan')" class="mt-4">
    <div class="flex flex-wrap items-center gap-3">
      <button
        v-if="!fm.scanning"
        type="button"
        class="rounded border border-slate-600 px-3 py-1 text-sm text-slate-200 hover:border-slate-400 disabled:opacity-50"
        :disabled="fm.loading"
        @click="fm.scanBand()"
      >
        {{ fm.scan?.hits.length ? t('fm.scanNew') : t('fm.scan') }}
      </button>
      <template v-else>
        <button
          type="button"
          class="rounded border border-slate-600 px-3 py-1 text-sm text-slate-200 hover:border-slate-400"
          @click="fm.cancelScan()"
        >
          {{ t('dab.cancelScan') }}
        </button>
        <span class="inline-flex items-center gap-2 text-sm text-slate-400">
          <span class="inline-block h-2 w-2 animate-pulse rounded-full bg-emerald-500"></span>
          {{ t('fm.scanning') }}
        </span>
      </template>
      <span v-if="fm.scan?.phase === 'done' && !fm.scanning" class="text-sm text-slate-500">
        {{ t('fm.scanDone') }}
      </span>
    </div>
    <p v-if="fm.scan?.error" class="mt-2 text-sm text-amber-400">{{ fm.scan.error }}</p>
    <ul v-if="!fm.scanning && fm.scan?.hits.length" class="mt-3 divide-y divide-slate-800 overflow-hidden rounded-lg border border-slate-800">
      <li
        v-for="hit in fm.scan.hits"
        :key="hit.freq_mhz"
        class="flex items-center justify-between bg-slate-900 px-4 py-2"
        :class="{ 'bg-emerald-500/10': isPlayingFreq(hit.freq_mhz) }"
      >
        <span class="min-w-0 truncate text-sm tabular-nums">
          {{ hit.freq_mhz.toFixed(1) }} MHz
          <span class="ml-2 text-xs text-slate-500">{{ hit.power_db.toFixed(0) }} dB</span>
        </span>
        <span class="flex shrink-0 items-center gap-2">
          <button
            v-if="!isPlayingFreq(hit.freq_mhz)"
            type="button"
            class="rounded bg-slate-800 px-2 py-1 text-xs text-slate-100 hover:bg-slate-700 disabled:opacity-50"
            :disabled="fm.loading"
            @click="fm.start(hit.freq_mhz)"
          >
            {{ t('common.listen') }}
          </button>
          <span v-else class="text-xs text-emerald-400">{{ t('common.playing') }}</span>
          <button
            type="button"
            class="text-sm text-slate-500 hover:text-amber-300"
            :title="t('fm.savePreset')"
            @click="fm.addPreset(hit.freq_mhz.toFixed(1), hit.freq_mhz)"
          >
            ☆
          </button>
        </span>
      </li>
    </ul>
  </section>

  <!-- Presets -->
  <section :aria-label="t('fm.presets')" class="mt-4">
    <div class="mb-2 flex items-center justify-between">
      <h2 class="text-sm text-slate-400">{{ t('fm.presets') }}</h2>
    </div>
    <form
      v-if="freqMhz !== null"
      class="mb-3 flex flex-wrap items-center gap-2"
      @submit.prevent="savePreset"
    >
      <input
        v-model="presetName"
        type="text"
        :placeholder="t('fm.presetNamePlaceholder')"
        class="w-40 rounded border border-slate-700 bg-slate-800 px-2 py-1 text-sm text-slate-100 placeholder:text-slate-500 focus:border-emerald-500 focus:outline-none"
      />
      <button
        type="submit"
        class="rounded border border-slate-600 px-3 py-1 text-sm text-slate-200 hover:border-slate-400 disabled:opacity-50"
        :disabled="!presetName.trim()"
      >
        {{ t('fm.savePreset') }}
      </button>
    </form>
    <div v-if="!fm.presets.length" class="rounded-lg border border-slate-800 bg-slate-900 p-6 text-center">
      <p class="text-sm text-slate-400">{{ t('fm.noPresetsTitle') }}</p>
      <p class="mt-1 text-sm text-slate-500">{{ t('fm.noPresetsHint') }}</p>
    </div>
    <ul v-else class="divide-y divide-slate-800 overflow-hidden rounded-lg border border-slate-800">
      <li
        v-for="preset in fm.presets"
        :key="preset.name"
        class="flex items-center justify-between bg-slate-900 px-4 py-2"
        :class="{ 'bg-emerald-500/10': isPlaying(preset) }"
      >
        <span class="min-w-0 truncate text-sm">
          {{ preset.name }}
          <span class="ml-2 text-xs tabular-nums text-slate-500">{{ preset.freq_mhz.toFixed(1) }} MHz</span>
        </span>
        <span class="flex shrink-0 items-center gap-2">
          <button
            type="button"
            class="text-sm"
            :class="isPlaying(preset) ? 'cursor-default text-emerald-400' : 'text-slate-500 hover:text-amber-300'"
            :title="t('common.removeFavorite')"
            @click="fm.deletePreset(preset.name)"
          >
            ✕
          </button>
          <button
            v-if="!isPlaying(preset)"
            type="button"
            class="rounded bg-slate-800 px-2 py-1 text-xs text-slate-100 hover:bg-slate-700 disabled:opacity-50"
            :disabled="fm.loading"
            @click="fm.start(preset.freq_mhz)"
          >
            {{ t('common.listen') }}
          </button>
          <span v-else class="text-xs text-emerald-400">{{ t('common.playing') }}</span>
        </span>
      </li>
    </ul>
  </section>
</template>
