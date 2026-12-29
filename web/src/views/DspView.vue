<script setup lang="ts">
import { computed, onMounted, onUnmounted, ref, watch } from 'vue'
import { useI18n } from 'vue-i18n'

import {
  applyDspPreset,
  deleteDspPreset,
  fetchAutoEqProfile,
  fetchCamillaConfig,
  fetchDsp,
  fetchDspPresets,
  fetchSpectrum,
  importDspApo,
  installCamilla,
  putCamillaConfig,
  releaseCamillaControl,
  removeDspIr,
  resetDspClipping,
  saveDspPreset,
  searchAutoEq,
  updateDsp,
  updateSpectrum,
  uploadDspIr,
  type AutoEqProfile,
  type CamillaInstallReport,
  type DspBand,
  type DspImportResult,
  type DspPreset,
  type DspStatus,
  type SpectrumStatus,
} from '@/api/client'

const { t } = useI18n({ useScope: 'global' })

const dsp = ref<DspStatus | null>(null)
const dspBands = ref<DspBand[]>([])
const dspPreamp = ref(0)
const dspError = ref<string | null>(null)
const dspBusy = ref(false)
const dspSaved = ref(false)
let dspPollTimer: ReturnType<typeof setInterval> | null = null
let metersTimer: ReturnType<typeof setInterval> | null = null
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
    spectrum.value = await fetchSpectrum().catch(() => null)
    syncMetersWatch()
    syncSpectrumWatch()
  } catch (err) {
    dspError.value = err instanceof Error ? err.message : String(err)
  }
}

/** Démarre/arrête la scrutation des mesures selon l'état du moteur. */
function syncMetersWatch() {
  if (engineIsCamilla.value && dsp.value?.active) {
    watchDspMeters()
  } else if (metersTimer) {
    clearInterval(metersTimer)
    metersTimer = null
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
        syncMetersWatch()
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
/** Mode avancé : le YAML camillaDSP de l'utilisateur a la main,
 * l'éditeur de bandes est en lecture seule (le bandeau et le bouton
 * de reprise restent visibles même après un passage par le moteur
 * interne : le drapeau persiste côté serveur). */
const advancedMode = computed(() => dsp.value?.advanced ?? false)
/** Courbe verrouillée : sauvegarde ou application en cours, ou mode
 * avancé — les poignées ne sont pas déplaçables (gardes
 * pointer/molette + retour visuel : badge, canvas atténué,
 * poignées grisées). */
const curveLocked = computed(
  () => dspBusy.value || (dsp.value?.applying ?? false) || advancedMode.value,
)

// --- Installation de camillaDSP (sans root, depuis la release piondes) ---

const camillaInstalling = ref(false)
const camillaInstallReport = ref<CamillaInstallReport | null>(null)

/** Télécharge le binaire (backend PipeWire) de l'architecture
 * courante vers ~/.local/bin/camilladsp : le moteur camillaDSP
 * devient utilisable au retour, sans droit root. */
async function installCamillaDsp() {
  camillaInstalling.value = true
  dspError.value = null
  camillaInstallReport.value = null
  try {
    camillaInstallReport.value = await installCamilla()
    await loadDsp()
  } catch (err) {
    dspError.value = err instanceof Error ? err.message : String(err)
  } finally {
    camillaInstalling.value = false
  }
}

// --- Mesures camillaDSP (VU-mètres, écrêtage, charge) ---

/** dB → pourcentage de barre : -60 dB (silence) à 0 dB (pleine
 * échelle, saturation imminente). */
function dbToPercent(db: number): number {
  return Math.max(0, Math.min(100, ((db + 60) / 60) * 100))
}

const metersLeft = computed(() => {
  const meters = dsp.value?.camilla.meters
  return {
    rms: meters?.rms ? dbToPercent(meters.rms[0]) : 0,
    peak: meters?.peak ? dbToPercent(meters.peak[0]) : 0,
  }
})
const metersRight = computed(() => {
  const meters = dsp.value?.camilla.meters
  return {
    rms: meters?.rms ? dbToPercent(meters.rms[1]) : 0,
    peak: meters?.peak ? dbToPercent(meters.peak[1]) : 0,
  }
})

/** Scrutation légère des mesures (500 ms) quand le moteur camillaDSP
 * est actif : le serveur sert sa dernière valeur scrutée, la
 * requête reste un GET /api/dsp ordinaire. Ne touche PAS au tampon
 * d'édition local des bandes. */
function watchDspMeters() {
  if (metersTimer) return
  metersTimer = setInterval(async () => {
    const status = await fetchDsp().catch(() => null)
    if (status) dsp.value = status
    const stillCamilla = status?.engine === 'camilladsp' && status.active
    if (!stillCamilla && metersTimer) {
      clearInterval(metersTimer)
      metersTimer = null
    }
  }, 500)
}

async function resetClipping() {
  dspBusy.value = true
  dspError.value = null
  try {
    dsp.value = await resetDspClipping()
  } catch (err) {
    dspError.value = err instanceof Error ? err.message : String(err)
  } finally {
    dspBusy.value = false
  }
}

// --- Analyseur de spectre (FFT maison, activable) ---

const spectrum = ref<SpectrumStatus | null>(null)
const spectrumCanvas = ref<HTMLCanvasElement | null>(null)
let spectrumTimer: ReturnType<typeof setInterval> | null = null

/** Hauteur d'une barre : dBFS (-60..0) → 0..100 %. */
function bandHeight(db: number): number {
  return Math.max(0, Math.min(1, (db + 60) / 60)) * 100
}

/** Scrutation légère (~10 Hz) : le serveur sert le dernier frame
 * calculé — les frames ne passent pas par le bus WebSocket. */
function syncSpectrumWatch() {
  const shouldRun = spectrum.value?.enabled ?? false
  if (shouldRun && !spectrumTimer) {
    spectrumTimer = setInterval(async () => {
      const status = await fetchSpectrum().catch(() => null)
      if (status) {
        spectrum.value = status
        drawSpectrum()
      }
    }, 100)
  } else if (!shouldRun && spectrumTimer) {
    clearInterval(spectrumTimer)
    spectrumTimer = null
  }
}

async function toggleSpectrum() {
  const target = !spectrum.value?.enabled
  dspBusy.value = true
  dspError.value = null
  try {
    spectrum.value = await updateSpectrum(target)
    syncSpectrumWatch()
  } catch (err) {
    dspError.value = err instanceof Error ? err.message : String(err)
    spectrum.value = await fetchSpectrum().catch(() => spectrum.value)
  } finally {
    dspBusy.value = false
  }
}

/** Position X d'une fréquence dans le spectre : les bandes sont
 * log-espacées (20 Hz → 20 kHz sur 64 bandes), la barre k couvre
 * [edges[k], edges[k+1]] — la fréquence f tombe dans la barre
 * 64·log10(f/20)/3, positionnée au centre de la barre. */
function spectrumXOf(f: number, barWidth: number, barCount: number): number {
  const index = (barCount * Math.log10(f / 20)) / 3
  const gap = 1.5
  const clamped = Math.max(0, Math.min(barCount - 0.01, index))
  return clamped * (barWidth + gap) + barWidth / 2
}

/** Dessine les barres : une par bande log, dégradé selon le niveau,
 * avec axes légendés (dB à gauche, fréquences en bas). */
function drawSpectrum() {
  const canvas = spectrumCanvas.value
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
  const bands = spectrum.value?.bands ?? []
  if (!bands.length) return
  // Bande de légende X en bas : les barres ne l'occupent pas.
  const legendHeight = 14
  const plotHeight = height - legendHeight
  const gap = 1.5
  const barWidth = (width - gap * (bands.length - 1)) / bands.length

  // Grille horizontale : 0, -20, -40, -60 dBFS.
  ctx.strokeStyle = '#334155'
  ctx.lineWidth = 1
  ctx.fillStyle = '#64748b'
  ctx.font = '9px sans-serif'
  for (const db of [0, -20, -40, -60]) {
    const y = (bandHeight(db) / 100) * plotHeight
    ctx.beginPath()
    ctx.moveTo(0, y)
    ctx.lineTo(width, y)
    ctx.stroke()
    ctx.fillText(`${db}`, 2, Math.max(9, y - 2))
  }
  // Grille verticale : 20, 100, 1k, 10k, 20k (échelle log des bandes).
  for (const f of [20, 100, 1000, 10000, 20000]) {
    const x = spectrumXOf(f, barWidth, bands.length)
    ctx.beginPath()
    ctx.moveTo(x, 0)
    ctx.lineTo(x, plotHeight)
    ctx.stroke()
    const label = f >= 1000 ? `${f / 1000}k` : `${f}`
    ctx.fillText(label, Math.min(Math.max(x - 6, 2), width - 18), height - 3)
  }

  bands.forEach((db, index) => {
    const barHeight = (bandHeight(db) / 100) * plotHeight
    if (barHeight <= 0.5) return
    const x = index * (barWidth + gap)
    // Dégradé : emerald dans les niveaux bas, ambre en approche 0 dB.
    const level = bandHeight(db) / 100
    ctx.fillStyle = level > 0.85 ? '#f59e0b' : '#34d399'
    ctx.fillRect(x, plotHeight - barHeight, barWidth, barHeight)
  })
}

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

// --- Onglets de correction : import APO manuel, AutoEq, YAML avancé ---

const dspTab = ref<'apo' | 'autoeq' | 'yaml'>('apo')

// --- AutoEq : recherche de profils de correction ---

const autoEqQuery = ref('')
const autoEqResults = ref<AutoEqProfile[]>([])
const autoEqBusy = ref(false)
const autoEqError = ref<string | null>(null)

async function searchAutoEqNow() {
  const query = autoEqQuery.value.trim()
  if (query.length < 2) return
  autoEqBusy.value = true
  autoEqError.value = null
  try {
    autoEqResults.value = await searchAutoEq(query)
  } catch (err) {
    autoEqError.value = err instanceof Error ? err.message : String(err)
  } finally {
    autoEqBusy.value = false
  }
}

/** Récupère le profil choisi, l'aligne sur le flux d'import APO
 * (analyse puis application sur confirmation) et bascule sur
 * l'onglet APO pour montrer le résultat. */
async function pickAutoEqProfile(profile: AutoEqProfile) {
  autoEqBusy.value = true
  autoEqError.value = null
  dspApoResult.value = null
  try {
    const { content } = await fetchAutoEqProfile(profile.sha)
    dspApoText.value = content
    await analyzeApo()
    dspTab.value = 'apo'
  } catch (err) {
    autoEqError.value = err instanceof Error ? err.message : String(err)
  } finally {
    autoEqBusy.value = false
  }
}

// --- Configuration avancée camillaDSP (YAML) ---

const camillaYaml = ref('')
const camillaYamlBusy = ref(false)
const camillaYamlSaved = ref(false)
const camillaYamlLoaded = ref(false)

async function loadCamillaConfig(force = false) {
  if (camillaYamlLoaded.value && !force) return
  try {
    const status = await fetchCamillaConfig()
    camillaYaml.value = status.yaml ?? ''
    camillaYamlLoaded.value = true
  } catch (err) {
    dspError.value = err instanceof Error ? err.message : String(err)
  }
}

/** Valide (apply=false) ou valide+applique (apply=true) le YAML
 * déposé. En cas d'erreur de validation, le serveur renvoie le
 * détail (400). */
async function applyCamillaYaml(apply: boolean) {
  camillaYamlBusy.value = true
  dspError.value = null
  camillaYamlSaved.value = false
  try {
    const status = await putCamillaConfig(camillaYaml.value, apply)
    dsp.value = status
    dspBands.value = status.bands.map((band) => ({ ...band }))
    dspPreamp.value = status.preamp
    camillaYamlLoaded.value = true
    if (apply) camillaYamlSaved.value = true
    syncMetersWatch()
  } catch (err) {
    dspError.value = err instanceof Error ? err.message : String(err)
  } finally {
    camillaYamlBusy.value = false
  }
}

/** Reprend le contrôle : le serveur régénère le YAML depuis les
 * bandes de l'éditeur et l'applique à chaud. */
async function releaseControl() {
  dspBusy.value = true
  dspError.value = null
  try {
    const status = await releaseCamillaControl()
    dsp.value = status
    dspBands.value = status.bands.map((band) => ({ ...band }))
    dspPreamp.value = status.preamp
    await loadCamillaConfig(true)
  } catch (err) {
    dspError.value = err instanceof Error ? err.message : String(err)
  } finally {
    dspBusy.value = false
  }
}

watch(dspTab, (tab) => {
  if (tab === 'yaml' && engineIsCamilla.value) loadCamillaConfig()
})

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

const CURVE_FMIN = 20
const CURVE_FMAX = 20000
const CURVE_DBMIN = -24
const CURVE_DBMAX = 24

function xOfF(f: number, width: number): number {
  return ((Math.log10(f) - Math.log10(CURVE_FMIN)) / (Math.log10(CURVE_FMAX) - Math.log10(CURVE_FMIN))) * width
}
function yOfDb(db: number, height: number): number {
  return height - ((db - CURVE_DBMIN) / (CURVE_DBMAX - CURVE_DBMIN)) * height
}
function fOfX(x: number, width: number): number {
  const ratio = Math.max(0, Math.min(1, x / Math.max(1, width)))
  return CURVE_FMIN * Math.pow(CURVE_FMAX / CURVE_FMIN, ratio)
}
function dbOfY(y: number, height: number): number {
  const ratio = Math.max(0, Math.min(1, 1 - y / Math.max(1, height)))
  return CURVE_DBMIN + ratio * (CURVE_DBMAX - CURVE_DBMIN)
}

/** Les coupures (passe-bas/passe-haut) ignorent le gain : leur
 * poignée reste à 0 dB et le drag n'agit que sur la fréquence. */
function bandUsesGain(kind: DspBand['kind']): boolean {
  return kind !== 'lowpass' && kind !== 'highpass'
}

/** Position d'une poignée de bande sur le canvas (CSS pixels). */
function bandHandle(band: DspBand): { x: number; y: number } | null {
  const canvas = curveCanvas.value
  if (!canvas || !band.enabled) return null
  const width = canvas.clientWidth
  const height = canvas.clientHeight
  return {
    x: xOfF(band.frequency, width),
    y: yOfDb(bandUsesGain(band.kind) ? band.gain : 0, height),
  }
}

/** Drag en cours : index de la bande déplacée (null sinon). */
const draggingBand = ref<number | null>(null)

function onCurvePointerDown(event: PointerEvent) {
  const canvas = curveCanvas.value
  if (!canvas || curveLocked.value) return
  const rect = canvas.getBoundingClientRect()
  const x = event.clientX - rect.left
  const y = event.clientY - rect.top
  for (let index = dspBands.value.length - 1; index >= 0; index -= 1) {
    const band = dspBands.value[index]
    if (!band) continue
    const handle = bandHandle(band)
    if (!handle) continue
    if (Math.hypot(handle.x - x, handle.y - y) <= 22) {
      draggingBand.value = index
      canvas.setPointerCapture(event.pointerId)
      event.preventDefault()
      return
    }
  }
}

function onCurvePointerMove(event: PointerEvent) {
  if (draggingBand.value === null) return
  const canvas = curveCanvas.value
  const band = dspBands.value[draggingBand.value]
  if (!canvas || !band) return
  const rect = canvas.getBoundingClientRect()
  band.frequency = Math.round(Math.max(10, Math.min(20000, fOfX(event.clientX - rect.left, canvas.clientWidth))))
  if (bandUsesGain(band.kind)) {
    band.gain = Math.round(Math.max(-24, Math.min(24, dbOfY(event.clientY - rect.top, canvas.clientHeight))) * 10) / 10
  }
  drawCurve()
}

function onCurvePointerUp(event: PointerEvent) {
  if (draggingBand.value === null) return
  draggingBand.value = null
  const canvas = curveCanvas.value
  if (canvas?.hasPointerCapture(event.pointerId)) {
    canvas.releasePointerCapture(event.pointerId)
  }
  if (dspBandsDirty.value) applyDspBands()
}

/** Molette sur une poignée : ajuste le facteur de qualité. */
function onCurveWheel(event: WheelEvent) {
  if (curveLocked.value) return
  const canvas = curveCanvas.value
  if (!canvas) return
  const rect = canvas.getBoundingClientRect()
  const x = event.clientX - rect.left
  const y = event.clientY - rect.top
  for (let index = dspBands.value.length - 1; index >= 0; index -= 1) {
    const band = dspBands.value[index]
    if (!band) continue
    const handle = bandHandle(band)
    if (!handle) continue
    if (Math.hypot(handle.x - x, handle.y - y) <= 22) {
      const factor = event.deltaY < 0 ? 1.1 : 1 / 1.1
      band.q = Math.round(Math.max(0.1, Math.min(20, band.q * factor)) * 10) / 10
      event.preventDefault()
      drawCurve()
      // camillaDSP : application à chaud, bon marché. Moteur interne :
      // l'application redémarre PipeWire — on laisse le bouton
      // « Appliquer » faire le travail.
      if (engineIsCamilla.value && dspBandsDirty.value) applyDspBands()
      return
    }
  }
}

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
  const xOf = (f: number) => xOfF(f, width)
  const yOf = (db: number) => yOfDb(db, height)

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
    const f = CURVE_FMIN * Math.pow(CURVE_FMAX / CURVE_FMIN, i / steps)
    const db = responseDb(dspBands.value, dspPreamp.value, f)
    const x = xOf(f)
    const y = yOf(Math.max(CURVE_DBMIN, Math.min(CURVE_DBMAX, db)))
    if (i === 0) ctx.moveTo(x, y)
    else ctx.lineTo(x, y)
  }
  ctx.stroke()

  // Poignées des bandes actives : drag = fréquence/gain, molette = Q.
  dspBands.value.forEach((band, index) => {
    const handle = bandHandle(band)
    if (!handle) return
    ctx.beginPath()
    ctx.arc(handle.x, handle.y, draggingBand.value === index ? 9 : 7, 0, 2 * Math.PI)
    // Verrouillées (sauvegarde/application/mode avancé) : grisées.
    ctx.fillStyle = curveLocked.value
      ? '#475569'
      : draggingBand.value === index
        ? '#fbbf24'
        : '#34d399'
    ctx.fill()
    ctx.strokeStyle = '#052e16'
    ctx.lineWidth = 1.5
    ctx.stroke()
  })
}

watch([dspBands, dspPreamp], drawCurve, { deep: true })
watch(curveLocked, drawCurve)

onMounted(async () => {
  await loadDsp()
  drawCurve()
})

onUnmounted(() => {
  if (dspPollTimer) clearInterval(dspPollTimer)
  if (metersTimer) clearInterval(metersTimer)
  if (spectrumTimer) clearInterval(spectrumTimer)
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
      <span v-if="dsp?.camilla.installed">
        <span v-if="dsp?.camilla.running" class="text-emerald-400">
          {{ t('dsp.camillaRunning') }}{{ dsp?.camilla.version ? ` — ${dsp.camilla.version}` : '' }}
        </span>
        <span v-else class="text-slate-400">{{ t('dsp.camillaIdle') }}</span>
      </span>
    </div>
    <!-- camillaDSP absent : le bouton d'installation doit rester visible
         quel que soit le moteur courant — sinon le verrou circulaire
         (option camilladsp désactivée tant que non installé) rend le
         bouton inatteignable. -->
    <div v-if="!dsp?.camilla.installed" class="mt-1 flex flex-wrap items-center gap-2 text-xs">
      <span class="text-amber-400">{{ t('dsp.camillaMissing') }}</span>
      <button
        type="button"
        class="rounded bg-emerald-600 px-2 py-1 text-xs font-medium text-white hover:bg-emerald-500 disabled:opacity-50"
        :disabled="camillaInstalling || dspBusy"
        @click="installCamillaDsp"
      >
        {{ camillaInstalling ? t('dsp.camillaInstalling') : t('dsp.camillaInstall') }}
      </button>
      <span v-if="camillaInstallReport" class="text-emerald-400">
        {{
          camillaInstallReport.version
            ? t('dsp.camillaInstallDone', { version: camillaInstallReport.version })
            : t('dsp.camillaInstallDoneNoVersion')
        }}
      </span>
    </div>
    <p v-if="dsp?.applying" class="mt-1 text-xs text-emerald-300">
      {{ t('dsp.applying') }}
    </p>
    <p v-else-if="dsp?.enabled" class="mt-1 text-xs text-slate-400">
      {{ dsp.active ? t('dsp.active') : t('dsp.inactive') }}
    </p>

    <!-- Mode avancé : le YAML de l'utilisateur a la main, l'éditeur de
         bandes est en lecture seule jusqu'à la reprise de contrôle. -->
    <div
      v-if="advancedMode"
      class="mt-4 flex flex-wrap items-center gap-3 rounded border border-amber-500/50 bg-amber-500/10 p-3"
    >
      <span class="text-sm text-amber-300">{{ t('dsp.advancedBanner') }}</span>
      <button
        type="button"
        class="rounded bg-amber-600 px-3 py-1.5 text-xs font-medium text-white hover:bg-amber-500 disabled:opacity-50"
        :disabled="dspBusy || dsp?.applying"
        @click="releaseControl"
      >
        {{ t('dsp.advancedRelease') }}
      </button>
    </div>

    <!-- Mesures camillaDSP : VU-mètres L/R (RMS + crête), écrêtage,
         charge de traitement. Uniquement quand le moteur tourne. -->
    <div
      v-if="engineIsCamilla && dsp?.camilla.running"
      class="mt-4 flex flex-wrap items-center gap-4 rounded border border-slate-800 bg-slate-950/60 p-3"
    >
      <div class="flex flex-col gap-1">
        <div class="flex items-center gap-2">
          <span class="w-2 text-xs text-slate-400">L</span>
          <div class="relative h-2 w-40 overflow-hidden rounded bg-slate-800">
            <div
              class="h-full rounded bg-emerald-500"
              :style="{ width: `${metersLeft.rms}%` }"
            ></div>
            <div
              class="absolute top-0 h-full w-0.5 bg-amber-300"
              :style="{ left: `${metersLeft.peak}%` }"
            ></div>
          </div>
        </div>
        <div class="flex items-center gap-2">
          <span class="w-2 text-xs text-slate-400">R</span>
          <div class="relative h-2 w-40 overflow-hidden rounded bg-slate-800">
            <div
              class="h-full rounded bg-emerald-500"
              :style="{ width: `${metersRight.rms}%` }"
            ></div>
            <div
              class="absolute top-0 h-full w-0.5 bg-amber-300"
              :style="{ left: `${metersRight.peak}%` }"
            ></div>
          </div>
        </div>
      </div>
      <div class="flex items-center gap-2 text-xs">
        <span
          class="rounded px-2 py-1"
          :class="dsp.camilla.meters.clipped ? 'bg-red-500/20 text-red-300' : 'bg-slate-800 text-slate-400'"
        >
          {{ t('dsp.clipCount') }} : {{ dsp.camilla.meters.clipped ?? 0 }}
        </span>
        <button
          v-if="dsp.camilla.meters.clipped"
          type="button"
          class="rounded border border-slate-700 px-2 py-1 text-slate-300 hover:border-slate-500 disabled:opacity-50"
          :disabled="dspBusy"
          @click="resetClipping"
        >
          {{ t('dsp.clipReset') }}
        </button>
      </div>
      <span v-if="dsp.camilla.meters.load !== null" class="text-xs text-slate-400">
        {{ t('dsp.cpuLoad') }} : {{ dsp.camilla.meters.load }} %
      </span>
    </div>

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
          class="w-16 rounded border border-slate-700 bg-slate-900 px-2 py-1 text-xs text-slate-100 focus:border-emerald-500 focus:outline-none disabled:opacity-50"
          :disabled="advancedMode"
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
          class="rounded border border-slate-700 bg-slate-900 px-2 py-1 text-xs text-slate-100 focus:border-emerald-500 focus:outline-none disabled:opacity-50"
          :aria-label="t('dsp.kind')"
          :disabled="advancedMode"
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
            class="w-20 rounded border border-slate-700 bg-slate-900 px-2 py-1 text-xs text-slate-100 focus:border-emerald-500 focus:outline-none disabled:opacity-50"
            :disabled="advancedMode"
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
            class="w-16 rounded border border-slate-700 bg-slate-900 px-2 py-1 text-xs text-slate-100 focus:border-emerald-500 focus:outline-none disabled:opacity-50"
            :disabled="advancedMode"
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
            class="w-16 rounded border border-slate-700 bg-slate-900 px-2 py-1 text-xs text-slate-100 focus:border-emerald-500 focus:outline-none disabled:opacity-50"
            :disabled="advancedMode"
          />
        </label>
        <label class="flex items-center gap-1 text-xs text-slate-400">
          <input
            v-model="band.enabled"
            type="checkbox"
            class="h-4 w-4 accent-emerald-600 disabled:opacity-50"
            :disabled="advancedMode"
          />
          {{ t('dsp.bandEnabled') }}
        </label>
        <button
          type="button"
          class="ml-auto rounded border border-slate-700 px-2 py-1 text-xs text-slate-400 hover:border-red-500 hover:text-red-400 disabled:opacity-50"
          :disabled="advancedMode"
          @click="removeDspBand(index)"
        >
          {{ t('dsp.removeBand') }}
        </button>
      </div>
      <div class="flex items-center gap-3">
        <button
          type="button"
          class="rounded border border-slate-700 px-3 py-1.5 text-sm text-slate-300 hover:border-slate-500 disabled:opacity-50"
          :disabled="dspBands.length >= DSP_MAX_BANDS || advancedMode"
          @click="addDspBand"
        >
          {{ t('dsp.addBand') }}
        </button>
        <button
          type="button"
          class="rounded bg-emerald-600 px-3 py-1.5 text-sm font-medium text-white hover:bg-emerald-500 disabled:opacity-50"
          :disabled="dspBusy || dsp?.applying || !dspBandsDirty || advancedMode"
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
      <div class="flex flex-wrap items-center gap-2">
        <span class="text-xs text-slate-400">{{ t('dsp.curve') }}</span>
        <span
          v-if="curveLocked"
          class="animate-pulse text-xs text-amber-400"
        >
          {{ t('dsp.curveLocked') }}
        </span>
      </div>
      <span class="text-xs text-slate-500">{{ t('dsp.curveHint') }}</span>
      <canvas
        ref="curveCanvas"
        class="h-40 w-full touch-none rounded border border-slate-800 bg-slate-950 sm:h-56"
        :class="curveLocked ? 'cursor-not-allowed opacity-50' : 'cursor-crosshair'"
        :aria-label="t('dsp.curve')"
        @pointerdown="onCurvePointerDown"
        @pointermove="onCurvePointerMove"
        @pointerup="onCurvePointerUp"
        @pointercancel="onCurvePointerUp"
        @wheel="onCurveWheel"
      ></canvas>
    </div>

    <!-- Analyseur de spectre : FFT côté serveur sur le monitor du
         sink par défaut — activable, fonctionne tous moteurs. -->
    <div class="mt-4 flex flex-col gap-2">
      <label class="flex items-center gap-2 text-sm text-slate-300">
        <input
          type="checkbox"
          class="h-4 w-4 accent-emerald-600"
          :checked="spectrum?.enabled ?? false"
          :disabled="dspBusy"
          @change="toggleSpectrum"
        />
        {{ t('dsp.spectrumToggle') }}
      </label>
      <p class="text-xs text-slate-500">{{ t('dsp.spectrumHint') }}</p>
      <p v-if="spectrum?.detail" class="text-xs text-amber-400">{{ spectrum.detail }}</p>
      <canvas
        v-if="spectrum?.enabled"
        ref="spectrumCanvas"
        class="h-28 w-full rounded border border-slate-800 bg-slate-950"
        :aria-label="t('dsp.spectrumToggle')"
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
          :disabled="dspBusy || dsp?.applying || !dspPresetSelected || advancedMode"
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

    <!-- Correction : import APO manuel, profils AutoEq, YAML avancé
         (camillaDSP uniquement). -->
    <div class="mt-4 flex flex-col gap-2">
      <div class="flex flex-wrap gap-1 border-b border-slate-800 pb-1">
        <button
          type="button"
          class="rounded px-3 py-1.5 text-xs"
          :class="dspTab === 'apo' ? 'bg-slate-800 text-slate-100' : 'text-slate-400 hover:text-slate-200'"
          @click="dspTab = 'apo'"
        >
          {{ t('dsp.apoTitle') }}
        </button>
        <button
          type="button"
          class="rounded px-3 py-1.5 text-xs"
          :class="dspTab === 'autoeq' ? 'bg-slate-800 text-slate-100' : 'text-slate-400 hover:text-slate-200'"
          @click="dspTab = 'autoeq'"
        >
          {{ t('dsp.tabAutoEq') }}
        </button>
        <button
          v-if="engineIsCamilla"
          type="button"
          class="rounded px-3 py-1.5 text-xs"
          :class="dspTab === 'yaml' ? 'bg-slate-800 text-slate-100' : 'text-slate-400 hover:text-slate-200'"
          @click="dspTab = 'yaml'"
        >
          {{ t('dsp.tabYaml') }}
        </button>
      </div>

      <template v-if="dspTab === 'apo'">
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
            :disabled="dspBusy || dsp?.applying || advancedMode"
            @click="applyApoResult"
          >
            {{ t('dsp.apoApply') }}
          </button>
        </div>
        <p v-if="dspApoResult" class="text-xs text-slate-400">
          {{ t('dsp.apoResult', { bands: dspApoResult.bands.length, skipped: dspApoResult.skipped }) }}
          <span class="text-slate-200">{{ t('dsp.preamp') }} {{ dspApoResult.preamp }} dB</span>
        </p>
      </template>

      <template v-else-if="dspTab === 'autoeq'">
        <p class="text-xs text-slate-500">{{ t('dsp.autoEqHint') }}</p>
        <div class="flex flex-wrap items-center gap-2">
          <input
            v-model="autoEqQuery"
            type="search"
            :placeholder="t('dsp.autoEqPlaceholder')"
            class="w-56 rounded border border-slate-700 bg-slate-900 px-2 py-1 text-xs text-slate-100 focus:border-emerald-500 focus:outline-none"
            @keydown.enter.prevent="searchAutoEqNow"
          />
          <button
            type="button"
            class="rounded border border-slate-700 px-2 py-1 text-xs text-slate-300 hover:border-slate-500 disabled:opacity-50"
            :disabled="autoEqBusy || autoEqQuery.trim().length < 2"
            @click="searchAutoEqNow"
          >
            {{ t('dsp.autoEqSearch') }}
          </button>
        </div>
        <p v-if="autoEqError" class="text-xs text-red-400">{{ autoEqError }}</p>
        <p v-if="!autoEqError && autoEqResults.length === 0 && autoEqQuery" class="text-xs text-slate-500">
          {{ t('dsp.autoEqNone') }}
        </p>
        <ul v-if="autoEqResults.length" class="max-h-64 overflow-y-auto rounded border border-slate-800">
          <li
            v-for="profile in autoEqResults"
            :key="profile.sha"
            class="flex cursor-pointer items-center justify-between gap-2 border-b border-slate-800 px-2 py-1.5 text-xs last:border-b-0 hover:bg-slate-800"
            @click="pickAutoEqProfile(profile)"
          >
            <span class="text-slate-200">{{ profile.name }}</span>
            <span class="text-slate-500">{{ profile.source }}</span>
          </li>
        </ul>
        <p class="text-xs text-slate-500">
          {{ t('dsp.autoEqApplyHint') }}
        </p>
      </template>

      <template v-else>
        <p class="text-xs text-slate-500">{{ t('dsp.yamlHint') }}</p>
        <textarea
          v-model="camillaYaml"
          rows="12"
          class="rounded border border-slate-700 bg-slate-900 px-2 py-1 font-mono text-xs text-slate-100 focus:border-emerald-500 focus:outline-none"
          spellcheck="false"
        ></textarea>
        <div class="flex flex-wrap items-center gap-2">
          <button
            type="button"
            class="rounded border border-slate-700 px-2 py-1 text-xs text-slate-300 hover:border-slate-500 disabled:opacity-50"
            :disabled="camillaYamlBusy || !camillaYaml.trim()"
            @click="applyCamillaYaml(false)"
          >
            {{ t('dsp.yamlValidate') }}
          </button>
          <button
            type="button"
            class="rounded bg-emerald-600 px-2 py-1 text-xs font-medium text-white hover:bg-emerald-500 disabled:opacity-50"
            :disabled="camillaYamlBusy || !camillaYaml.trim()"
            @click="applyCamillaYaml(true)"
          >
            {{ t('dsp.yamlApply') }}
          </button>
          <span v-if="camillaYamlSaved" class="text-xs text-emerald-400">
            {{ t('dsp.saved') }}
          </span>
        </div>
        <p class="text-xs text-slate-500">{{ t('dsp.yamlAdvancedNote') }}</p>
      </template>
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
