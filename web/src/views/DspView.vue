<script setup lang="ts">
import { computed, onMounted, onUnmounted, ref, watch } from 'vue'
import { useI18n } from 'vue-i18n'

import {
  applyDspPreset,
  deleteDspPreset,
  fetchDsp,
  fetchDspPresets,
  importDspApo,
  removeDspIr,
  saveDspPreset,
  updateDsp,
  uploadDspIr,
  type DspBand,
  type DspImportResult,
  type DspPreset,
  type DspStatus,
} from '@/api/client'

const { t } = useI18n({ useScope: 'global' })

const dsp = ref<DspStatus | null>(null)
const dspBands = ref<DspBand[]>([])
const dspPreamp = ref(0)
const dspError = ref<string | null>(null)
const dspBusy = ref(false)
const dspSaved = ref(false)
let dspPollTimer: ReturnType<typeof setInterval> | null = null
const DSP_MAX_BANDS = 16

/** Presets nommés (liste complète) et nom en cours d'édition. */
const dspPresets = ref<DspPreset[]>([])
const dspPresetName = ref('')
const dspPresetSelected = ref('')
const dspPresetSaved = ref(false)
const dspPresetSelectedIsBuiltin = computed(
  () => dspPresets.value.find((preset) => preset.name === dspPresetSelected.value)?.builtin ?? false,
)

/** Import APO/AutoEQ : texte collé, résultat de l'analyse en attente. */
const dspApoText = ref('')
const dspApoResult = ref<DspImportResult | null>(null)

async function loadDsp() {
  try {
    const [status, presets] = await Promise.all([fetchDsp(), fetchDspPresets()])
    dsp.value = status
    dspBands.value = status.bands.map((band) => ({ ...band }))
    dspPreamp.value = status.preamp
    dspPresets.value = presets
  } catch (err) {
    dspError.value = err instanceof Error ? err.message : String(err)
  }
}

/** Après une modification, l'application redémarre PipeWire côté serveur
 * (tâche de fond) : on rafraîchit l'état jusqu'à la fin de l'application. */
function watchDspApplying() {
  if (dspPollTimer) return
  dspPollTimer = setInterval(async () => {
    try {
      const status = await fetchDsp()
      dsp.value = status
      if (!status.applying) {
        if (dspPollTimer) clearInterval(dspPollTimer)
        dspPollTimer = null
      }
    } catch {
      // PipeWire/piondes redémarre : l'erreur est transitoire, on
      // continue de scruter jusqu'au retour.
    }
  }, 2000)
}

/** Change le moteur de filtrage (interne ou camillaDSP). Un changement
 * de moteur ré-applique le DSP côté serveur (au premier basculement
 * depuis le moteur interne : un restart PipeWire évacue le fragment). */
async function changeEngine(engine: string) {
  dspBusy.value = true
  dspError.value = null
  try {
    const status = await updateDsp({ engine })
    dsp.value = status
    watchDspApplying()
  } catch (err) {
    dspError.value = err instanceof Error ? err.message : String(err)
    await loadDsp()
  } finally {
    dspBusy.value = false
  }
}

/** Active/désactive le DSP : restart PipeWire immédiat (~3 s de coupure). */
async function toggleDsp() {
  dspBusy.value = true
  dspError.value = null
  try {
    const status = await updateDsp({ enabled: dsp.value?.enabled ?? false })
    dsp.value = status
    watchDspApplying()
  } catch (err) {
    dspError.value = err instanceof Error ? err.message : String(err)
    // Retour à l'état serveur en cas d'échec.
    await loadDsp()
  } finally {
    dspBusy.value = false
  }
}

const engineIsCamilla = computed(() => dsp.value?.engine === 'camilladsp')

const dspBandsDirty = computed(() => {
  const current = dsp.value?.bands ?? []
  return (
    JSON.stringify(dspBands.value) !== JSON.stringify(current) ||
    dspPreamp.value !== (dsp.value?.preamp ?? 0)
  )
})

/** Applique les bandes et le préampli édités (restart si DSP actif). */
async function applyDspBands() {
  dspBusy.value = true
  dspError.value = null
  dspSaved.value = false
  try {
    const status = await updateDsp({ bands: dspBands.value, preamp: dspPreamp.value })
    dsp.value = status
    dspBands.value = status.bands.map((band) => ({ ...band }))
    dspPreamp.value = status.preamp
    dspSaved.value = true
    watchDspApplying()
  } catch (err) {
    dspError.value = err instanceof Error ? err.message : String(err)
  } finally {
    dspBusy.value = false
  }
}

// --- Presets : sauvegarder / appliquer / supprimer ---

async function saveCurrentAsPreset() {
  const name = dspPresetName.value.trim()
  if (!name) return
  dspBusy.value = true
  dspError.value = null
  dspPresetSaved.value = false
  try {
    dspPresets.value = await saveDspPreset(name)
    dspPresetName.value = ''
    dspPresetSelected.value = name
    dspPresetSaved.value = true
  } catch (err) {
    dspError.value = err instanceof Error ? err.message : String(err)
  } finally {
    dspBusy.value = false
  }
}

async function applySelectedPreset() {
  if (!dspPresetSelected.value) return
  dspBusy.value = true
  dspError.value = null
  try {
    const status = await applyDspPreset(dspPresetSelected.value)
    dsp.value = status
    dspBands.value = status.bands.map((band) => ({ ...band }))
    dspPreamp.value = status.preamp
    watchDspApplying()
  } catch (err) {
    dspError.value = err instanceof Error ? err.message : String(err)
  } finally {
    dspBusy.value = false
  }
}

async function deleteSelectedPreset() {
  if (!dspPresetSelected.value) return
  dspBusy.value = true
  dspError.value = null
  try {
    dspPresets.value = await deleteDspPreset(dspPresetSelected.value)
    dspPresetSelected.value = ''
  } catch (err) {
    dspError.value = err instanceof Error ? err.message : String(err)
  } finally {
    dspBusy.value = false
  }
}

// --- Import APO / AutoEQ : analyser puis appliquer sur confirmation ---

async function analyzeApo() {
  dspError.value = null
  dspApoResult.value = null
  if (!dspApoText.value.trim()) return
  try {
    dspApoResult.value = await importDspApo(dspApoText.value)
  } catch (err) {
    dspError.value = err instanceof Error ? err.message : String(err)
  }
}

/** Applique le résultat de l'import : remplace préampli et bandes. */
async function applyApoResult() {
  const result = dspApoResult.value
  if (!result) return
  dspBusy.value = true
  dspError.value = null
  try {
    const status = await updateDsp({ preamp: result.preamp, bands: result.bands })
    dsp.value = status
    dspBands.value = status.bands.map((band) => ({ ...band }))
    dspPreamp.value = status.preamp
    dspApoText.value = ''
    dspApoResult.value = null
    watchDspApplying()
  } catch (err) {
    dspError.value = err instanceof Error ? err.message : String(err)
  } finally {
    dspBusy.value = false
  }
}

// --- Convolveur IR : dépôt, activation, retrait ---

async function uploadIr(event: Event) {
  const file = (event.target as HTMLInputElement).files?.[0]
  if (!file) return
  dspBusy.value = true
  dspError.value = null
  try {
    dsp.value = await uploadDspIr(file)
  } catch (err) {
    dspError.value = err instanceof Error ? err.message : String(err)
  } finally {
    dspBusy.value = false
    ;(event.target as HTMLInputElement).value = ''
  }
}

async function toggleIr() {
  dspBusy.value = true
  dspError.value = null
  try {
    const status = await updateDsp({ ir_enabled: dsp.value?.ir.enabled ?? false })
    dsp.value = status
    watchDspApplying()
  } catch (err) {
    dspError.value = err instanceof Error ? err.message : String(err)
    await loadDsp()
  } finally {
    dspBusy.value = false
  }
}

async function removeIr() {
  dspBusy.value = true
  dspError.value = null
  try {
    dsp.value = await removeDspIr()
    watchDspApplying()
  } catch (err) {
    dspError.value = err instanceof Error ? err.message : String(err)
  } finally {
    dspBusy.value = false
  }
}

function addDspBand() {
  if (dspBands.value.length >= DSP_MAX_BANDS) return
  dspBands.value.push({ kind: 'peaking', frequency: 1000, gain: 0, q: 1, enabled: true })
}

function removeDspBand(index: number) {
  dspBands.value.splice(index, 1)
}

// --- Courbe de réponse : biquads RBJ côté client (mêmes formules que
// les filtres builtin PipeWire), cumul des bandes actives en dB.

interface Biquad {
  b0: number
  b1: number
  b2: number
  a1: number
  a2: number
}

function bandBiquad(band: DspBand): Biquad | null {
  if (!band.enabled) return null
  const w0 = (2 * Math.PI * band.frequency) / 48000
  const cw = Math.cos(w0)
  const sw = Math.sin(w0)
  // Coupures : RBJ passe-bas/passe-haut, le gain ne s'applique pas.
  if (band.kind === 'lowpass') {
    const alpha = sw / (2 * band.q)
    const a0 = 1 + alpha
    return {
      b0: (1 - cw) / 2 / a0,
      b1: (1 - cw) / a0,
      b2: (1 - cw) / 2 / a0,
      a1: (-2 * cw) / a0,
      a2: (1 - alpha) / a0,
    }
  }
  if (band.kind === 'highpass') {
    const alpha = sw / (2 * band.q)
    const a0 = 1 + alpha
    return {
      b0: (1 + cw) / 2 / a0,
      b1: (-(1 + cw)) / a0,
      b2: (1 + cw) / 2 / a0,
      a1: (-2 * cw) / a0,
      a2: (1 - alpha) / a0,
    }
  }
  if (band.gain === 0) return null
  const A = Math.pow(10, band.gain / 40)
  if (band.kind === 'peaking') {
    const alpha = sw / (2 * band.q)
    const a0 = 1 + alpha / A
    return {
      b0: (1 + alpha * A) / a0,
      b1: (-2 * cw) / a0,
      b2: (1 - alpha * A) / a0,
      a1: (-2 * cw) / a0,
      a2: (1 - alpha / A) / a0,
    }
  }
  // Rampes : formule RBJ basée sur Q (celle de PipeWire : alpha = sin(w0)/(2Q)).
  const alpha = sw / (2 * band.q)
  const sq = 2 * Math.sqrt(A) * alpha
  if (band.kind === 'lowshelf') {
    const a0 = A + 1 + (A - 1) * cw + sq
    return {
      b0: (A * (A + 1 - (A - 1) * cw + sq)) / a0,
      b1: (2 * A * (A - 1 - (A + 1) * cw)) / a0,
      b2: (A * (A + 1 - (A - 1) * cw - sq)) / a0,
      a1: (-2 * (A - 1 + (A + 1) * cw)) / a0,
      a2: (A + 1 + (A - 1) * cw - sq) / a0,
    }
  }
  const a0 = A + 1 - (A - 1) * cw + sq
  return {
    b0: (A * (A + 1 + (A - 1) * cw + sq)) / a0,
    b1: (-2 * A * (A - 1 - (A + 1) * cw)) / a0,
    b2: (A * (A + 1 + (A - 1) * cw - sq)) / a0,
    a1: (2 * (A - 1 - (A + 1) * cw)) / a0,
    a2: (A + 1 - (A - 1) * cw + sq) / a0,
  }
}

/** Réponse cumulée (dB) : préampli (offset constant) + bandes actives. */
function responseDb(bands: DspBand[], preamp: number, frequency: number): number {
  let total = preamp
  for (const band of bands) {
    const bq = bandBiquad(band)
    if (!bq) continue
    const w = (2 * Math.PI * frequency) / 48000
    const cos = Math.cos(w)
    const sin = Math.sin(w)
    const re = bq.b0 + bq.b1 * cos + bq.b2 * Math.cos(2 * w)
    const im = -(bq.b1 * sin + bq.b2 * Math.sin(2 * w))
    const reD = 1 + bq.a1 * cos + bq.a2 * Math.cos(2 * w)
    const imD = -(bq.a1 * sin + bq.a2 * Math.sin(2 * w))
    const num = re * re + im * im
    const den = reD * reD + imD * imD
    total += 10 * Math.log10(num / den)
  }
  return total
}

const curveCanvas = ref<HTMLCanvasElement | null>(null)

/** Dessine la courbe : axe X log (20 Hz à 20 kHz), axe Y dB (-24 à +24). */
function drawCurve() {
  const canvas = curveCanvas.value
  if (!canvas) return
  const dpr = window.devicePixelRatio || 1
  const width = canvas.clientWidth
  const height = canvas.clientHeight
  if (canvas.width !== width * dpr || canvas.height !== height * dpr) {
    canvas.width = width * dpr
    canvas.height = height * dpr
  }
  const ctx = canvas.getContext('2d')
  if (!ctx) return
  ctx.setTransform(dpr, 0, 0, dpr, 0, 0)
  ctx.clearRect(0, 0, width, height)
  const fMin = 20
  const fMax = 20000
  const dbMin = -24
  const dbMax = 24
  const xOf = (f: number) =>
    ((Math.log10(f) - Math.log10(fMin)) / (Math.log10(fMax) - Math.log10(fMin))) * width
  const yOf = (db: number) => height - ((db - dbMin) / (dbMax - dbMin)) * height

  ctx.strokeStyle = '#334155'
  ctx.lineWidth = 1
  for (const db of [-24, -12, -6, 0, 6, 12, 24]) {
    ctx.beginPath()
    ctx.moveTo(0, yOf(db))
    ctx.lineTo(width, yOf(db))
    ctx.stroke()
  }
  ctx.fillStyle = '#64748b'
  ctx.font = '10px sans-serif'
  for (const f of [20, 100, 1000, 10000]) {
    const x = xOf(f)
    ctx.beginPath()
    ctx.moveTo(x, 0)
    ctx.lineTo(x, height)
    ctx.stroke()
    ctx.fillText(f >= 1000 ? `${f / 1000}k` : `${f}`, Math.min(x + 2, width - 20), height - 3)
  }
  for (const db of [-24, -12, 12, 24]) {
    ctx.fillText(`${db > 0 ? '+' : ''}${db}`, 2, yOf(db) - 2)
  }

  ctx.strokeStyle = '#34d399'
  ctx.lineWidth = 2
  ctx.beginPath()
  const steps = 200
  for (let i = 0; i <= steps; i++) {
    const f = fMin * Math.pow(fMax / fMin, i / steps)
    const db = responseDb(dspBands.value, dspPreamp.value, f)
    const x = xOf(f)
    const y = yOf(Math.max(dbMin, Math.min(dbMax, db)))
    if (i === 0) ctx.moveTo(x, y)
    else ctx.lineTo(x, y)
  }
  ctx.stroke()
}

watch([dspBands, dspPreamp], drawCurve, { deep: true })

onMounted(async () => {
  await loadDsp()
  drawCurve()
})

onUnmounted(() => {
  if (dspPollTimer) clearInterval(dspPollTimer)
})
</script>

<template>
  <div v-if="dspError" class="mb-4 rounded border border-red-500/50 bg-red-500/10 p-3 text-sm text-red-300">
    {{ dspError }}
  </div>

  <section :aria-label="t('dsp.title')" class="rounded-lg border border-slate-800 bg-slate-900/50 p-4">
    <h2 class="text-base font-medium text-slate-200">{{ t('dsp.title') }}</h2>
    <p class="mt-1 text-xs text-slate-400">
      {{ t('dsp.hint') }}
    </p>

    <p v-if="dsp?.detail" class="mt-3 text-xs text-amber-400">
      {{ t('dsp.detail') }} : {{ dsp.detail }}
    </p>

    <label class="mt-4 flex items-center gap-2 text-sm text-slate-300">
      <input
        v-model="dsp!.enabled"
        type="checkbox"
        class="h-4 w-4 accent-emerald-600"
        :disabled="dspBusy || dsp?.applying"
        @change="toggleDsp"
      />
      {{ t('dsp.enableLabel') }}
    </label>
    <p v-if="!engineIsCamilla" class="mt-1 text-xs text-amber-400">
      {{ t('dsp.cutWarning') }}
    </p>
    <p v-else class="mt-1 text-xs text-emerald-400">
      {{ t('dsp.camillaHotApply') }}
    </p>

    <!-- Moteur de filtrage : interne (biquads PipeWire) ou camillaDSP
         (application à chaud, crossovers/IR avancés si installé). -->
    <div class="mt-4 flex flex-wrap items-center gap-2 text-xs text-slate-400">
      <span>{{ t('dsp.engineLabel') }}</span>
      <select
        :value="dsp?.engine ?? 'internal'"
        class="rounded border border-slate-700 bg-slate-800 px-2 py-1 text-slate-200 disabled:opacity-50"
        :disabled="dspBusy || dsp?.applying"
        @change="changeEngine(($event.target as HTMLSelectElement).value)"
      >
        <option value="internal">{{ t('dsp.engineInternal') }}</option>
        <option value="camilladsp" :disabled="!dsp?.camilla.installed">
          {{ t('dsp.engineCamilla') }}
        </option>
      </select>
      <span v-if="dsp?.engine === 'camilladsp'">
        <template v-if="dsp.camilla.installed">
          <span v-if="dsp.camilla.running" class="text-emerald-400">
            {{ t('dsp.camillaRunning') }}{{ dsp.camilla.version ? ` — ${dsp.camilla.version}` : '' }}
          </span>
          <span v-else class="text-slate-400">{{ t('dsp.camillaIdle') }}</span>
        </template>
        <span v-else class="text-amber-400">{{ t('dsp.camillaMissing') }}</span>
      </span>
    </div>
    <p v-if="dsp?.applying" class="mt-1 text-xs text-emerald-300">
      {{ t('dsp.applying') }}
    </p>
    <p v-else-if="dsp?.enabled" class="mt-1 text-xs text-slate-400">
      {{ dsp.active ? t('dsp.active') : t('dsp.inactive') }}
    </p>

    <div class="mt-4 flex flex-col gap-2">
      <span class="text-xs text-slate-400">{{ t('dsp.bandsTitle') }}</span>
      <label class="flex items-center gap-2 text-xs text-slate-400">
        {{ t('dsp.preamp') }}
        <input
          v-model.number="dspPreamp"
          type="number"
          min="-24"
          max="24"
          step="0.5"
          class="w-16 rounded border border-slate-700 bg-slate-900 px-2 py-1 text-xs text-slate-100 focus:border-emerald-500 focus:outline-none"
        />
        dB
      </label>
      <div
        v-for="(band, index) in dspBands"
        :key="index"
        class="flex flex-wrap items-center gap-2 rounded border border-slate-800 p-2"
      >
        <select
          v-model="band.kind"
          class="rounded border border-slate-700 bg-slate-900 px-2 py-1 text-xs text-slate-100 focus:border-emerald-500 focus:outline-none"
          :aria-label="t('dsp.kind')"
        >
          <option value="peaking">{{ t('dsp.kindPeaking') }}</option>
          <option value="lowshelf">{{ t('dsp.kindLowShelf') }}</option>
          <option value="highshelf">{{ t('dsp.kindHighShelf') }}</option>
          <option value="lowpass">{{ t('dsp.kindLowPass') }}</option>
          <option value="highpass">{{ t('dsp.kindHighPass') }}</option>
        </select>
        <label class="flex items-center gap-1 text-xs text-slate-400">
          {{ t('dsp.frequency') }}
          <input
            v-model.number="band.frequency"
            type="number"
            min="10"
            max="20000"
            class="w-20 rounded border border-slate-700 bg-slate-900 px-2 py-1 text-xs text-slate-100 focus:border-emerald-500 focus:outline-none"
          />
          Hz
        </label>
        <label class="flex items-center gap-1 text-xs text-slate-400">
          {{ t('dsp.gain') }}
          <input
            v-model.number="band.gain"
            type="number"
            min="-24"
            max="24"
            step="0.5"
            class="w-16 rounded border border-slate-700 bg-slate-900 px-2 py-1 text-xs text-slate-100 focus:border-emerald-500 focus:outline-none"
          />
          dB
        </label>
        <label class="flex items-center gap-1 text-xs text-slate-400">
          {{ t('dsp.quality') }}
          <input
            v-model.number="band.q"
            type="number"
            min="0.1"
            max="20"
            step="0.1"
            class="w-16 rounded border border-slate-700 bg-slate-900 px-2 py-1 text-xs text-slate-100 focus:border-emerald-500 focus:outline-none"
          />
        </label>
        <label class="flex items-center gap-1 text-xs text-slate-400">
          <input v-model="band.enabled" type="checkbox" class="h-4 w-4 accent-emerald-600" />
          {{ t('dsp.bandEnabled') }}
        </label>
        <button
          type="button"
          class="ml-auto rounded border border-slate-700 px-2 py-1 text-xs text-slate-400 hover:border-red-500 hover:text-red-400"
          @click="removeDspBand(index)"
        >
          {{ t('dsp.removeBand') }}
        </button>
      </div>
      <div class="flex items-center gap-3">
        <button
          type="button"
          class="rounded border border-slate-700 px-3 py-1.5 text-sm text-slate-300 hover:border-slate-500 disabled:opacity-50"
          :disabled="dspBands.length >= DSP_MAX_BANDS"
          @click="addDspBand"
        >
          {{ t('dsp.addBand') }}
        </button>
        <button
          type="button"
          class="rounded bg-emerald-600 px-3 py-1.5 text-sm font-medium text-white hover:bg-emerald-500 disabled:opacity-50"
          :disabled="dspBusy || dsp?.applying || !dspBandsDirty"
          @click="applyDspBands"
        >
          {{ t('dsp.apply') }}
        </button>
        <span v-if="dspSaved && !dsp?.applying" class="text-xs text-emerald-400">
          {{ t('dsp.saved') }}
        </span>
      </div>
    </div>

    <div class="mt-4 flex flex-col gap-1">
      <span class="text-xs text-slate-400">{{ t('dsp.curve') }}</span>
      <canvas
        ref="curveCanvas"
        class="h-40 w-full rounded border border-slate-800 bg-slate-950 sm:h-56"
        :aria-label="t('dsp.curve')"
      ></canvas>
    </div>

    <div class="mt-4 flex flex-col gap-2">
      <span class="text-xs text-slate-400">{{ t('dsp.presetsTitle') }}</span>
      <div class="flex flex-wrap items-center gap-2">
        <select
          v-model="dspPresetSelected"
          class="rounded border border-slate-700 bg-slate-900 px-2 py-1 text-xs text-slate-100 focus:border-emerald-500 focus:outline-none"
          :aria-label="t('dsp.presetSelect')"
        >
          <option value="" disabled>{{ t('dsp.presetSelect') }}</option>
          <option v-for="preset in dspPresets" :key="preset.name" :value="preset.name">
            {{ preset.name }} ({{ preset.bands.length }}){{ preset.builtin ? ` ${t('dsp.presetBuiltin')}` : '' }}
          </option>
        </select>
        <button
          type="button"
          class="rounded border border-slate-700 px-2 py-1 text-xs text-slate-300 hover:border-slate-500 disabled:opacity-50"
          :disabled="dspBusy || dsp?.applying || !dspPresetSelected"
          @click="applySelectedPreset"
        >
          {{ t('dsp.presetApply') }}
        </button>
        <button
          type="button"
          class="rounded border border-slate-700 px-2 py-1 text-xs text-slate-400 hover:border-red-500 hover:text-red-400 disabled:opacity-50"
          :disabled="dspBusy || !dspPresetSelected || dspPresetSelectedIsBuiltin"
          @click="deleteSelectedPreset"
        >
          {{ t('dsp.presetDelete') }}
        </button>
      </div>
      <div class="flex flex-wrap items-center gap-2">
        <input
          v-model="dspPresetName"
          type="text"
          :placeholder="t('dsp.presetNamePlaceholder')"
          class="w-40 rounded border border-slate-700 bg-slate-900 px-2 py-1 text-xs text-slate-100 focus:border-emerald-500 focus:outline-none"
        >
        <button
          type="button"
          class="rounded border border-slate-700 px-2 py-1 text-xs text-slate-300 hover:border-slate-500 disabled:opacity-50"
          :disabled="dspBusy || !dspPresetName.trim()"
          @click="saveCurrentAsPreset"
        >
          {{ t('dsp.presetSave') }}
        </button>
        <span v-if="dspPresetSaved" class="text-xs text-emerald-400">
          {{ t('dsp.saved') }}
        </span>
      </div>
    </div>

    <div class="mt-4 flex flex-col gap-2">
      <span class="text-xs text-slate-400">{{ t('dsp.apoTitle') }}</span>
      <p class="text-xs text-slate-500">{{ t('dsp.apoHint') }}</p>
      <textarea
        v-model="dspApoText"
        rows="4"
        class="rounded border border-slate-700 bg-slate-900 px-2 py-1 font-mono text-xs text-slate-100 focus:border-emerald-500 focus:outline-none"
        :placeholder="t('dsp.apoPlaceholder')"
      ></textarea>
      <div class="flex flex-wrap items-center gap-2">
        <button
          type="button"
          class="rounded border border-slate-700 px-2 py-1 text-xs text-slate-300 hover:border-slate-500 disabled:opacity-50"
          :disabled="!dspApoText.trim()"
          @click="analyzeApo"
        >
          {{ t('dsp.apoAnalyze') }}
        </button>
        <button
          v-if="dspApoResult"
          type="button"
          class="rounded bg-emerald-600 px-2 py-1 text-xs font-medium text-white hover:bg-emerald-500 disabled:opacity-50"
          :disabled="dspBusy || dsp?.applying"
          @click="applyApoResult"
        >
          {{ t('dsp.apoApply') }}
        </button>
      </div>
      <p v-if="dspApoResult" class="text-xs text-slate-400">
        {{ t('dsp.apoResult', { bands: dspApoResult.bands.length, skipped: dspApoResult.skipped }) }}
        <span class="text-slate-200">{{ t('dsp.preamp') }} {{ dspApoResult.preamp }} dB</span>
      </p>
    </div>

    <div class="mt-4 flex flex-col gap-2">
      <span class="text-xs text-slate-400">{{ t('dsp.irTitle') }}</span>
      <p class="text-xs text-slate-500">{{ t('dsp.irHint') }}</p>
      <div class="flex flex-wrap items-center gap-2">
        <input
          type="file"
          accept="audio/wav,.wav"
          class="text-xs text-slate-400"
          :disabled="dspBusy"
          @change="uploadIr"
        />
        <button
          v-if="dsp?.ir.present"
          type="button"
          class="rounded border border-slate-700 px-2 py-1 text-xs text-slate-400 hover:border-red-500 hover:text-red-400 disabled:opacity-50"
          :disabled="dspBusy"
          @click="removeIr"
        >
          {{ t('dsp.irRemove') }}
        </button>
      </div>
      <label v-if="dsp?.ir.present" class="flex items-center gap-2 text-xs text-slate-400">
        <input
          v-model="dsp!.ir.enabled"
          type="checkbox"
          class="h-4 w-4 accent-emerald-600"
          :disabled="dspBusy || dsp?.applying"
          @change="toggleIr"
        />
        {{ t('dsp.irEnable') }}
      </label>
      <p v-if="dsp?.ir.present && !dsp.ir.enabled" class="text-xs text-slate-500">
        {{ t('dsp.irEnableHint') }}
      </p>
    </div>
  </section>
</template>
