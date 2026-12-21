<script setup lang="ts">
import { computed, onMounted, onUnmounted, reactive, ref, watch } from 'vue'
import { useI18n } from 'vue-i18n'

import {
  applyDspPreset,
  applyUpdate,
  deleteDspPreset,
  downloadUpdate,
  fetchBootConfig,
  fetchConfig,
  fetchDsp,
  fetchDspPresets,
  fetchSystemInfo,
  fetchTools,
  fetchUpdateCheck,
  importDspApo,
  removeDspIr,
  saveDspPreset,
  updateBootConfig,
  updateConfig,
  updateDsp,
  uploadDspIr,
  type AppConfig,
  type BootConfigStatus,
  type DspBand,
  type DspImportResult,
  type DspPreset,
  type DspStatus,
  type SystemInfo,
  type ToolStatus,
  type UpdateStatus,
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

// --- Égaliseur DSP (module-filter-chain PipeWire, désactivé par défaut) ---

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
    b1: (-2 * A * (A - 1 + (A + 1) * cw)) / a0,
    b2: (A * (A + 1 + (A - 1) * cw - sq)) / a0,
    a1: (2 * (A - 1 - (A + 1) * cw)) / a0,
    a2: (A + 1 - (A - 1) * cw - sq) / a0,
  }
}

/** Réponse cumulée (dB) des bandes actives à une fréquence donnée. */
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

/** Emplacement du Pi dans la maison (identification pour les assistants IA). */
const location = ref('')
const locationSaved = ref(false)

/** Mise à jour depuis les releases GitHub : vérification à l'ouverture,
 * installation via le helper sudo piondes-update (confirmation en
 * modale, aucun mot de passe à saisir). */
const update = ref<UpdateStatus | null>(null)
const updateChecking = ref(false)
const updateConfirming = ref(false)
const updateStage = ref<'idle' | 'downloading' | 'applying' | 'waiting'>('idle')
const updateError = ref<string | null>(null)

async function refreshUpdate() {
  updateChecking.value = true
  updateError.value = null
  try {
    update.value = await fetchUpdateCheck()
  } catch (err) {
    updateError.value = err instanceof Error ? err.message : String(err)
  } finally {
    updateChecking.value = false
  }
}

function cancelUpdate() {
  updateConfirming.value = false
  updateStage.value = 'idle'
  updateError.value = null
}

async function doUpdate() {
  updateError.value = null
  try {
    updateStage.value = 'downloading'
    await downloadUpdate()
    updateStage.value = 'applying'
    await applyUpdate()
    updateStage.value = 'waiting'
    await waitServerBack()
    // Le front est embarqué dans le binaire : un rechargement complet
    // sert la nouvelle interface après redémarrage du serveur.
    window.location.reload()
  } catch (err) {
    updateError.value = err instanceof Error ? err.message : String(err)
    updateStage.value = 'idle'
  }
}

/** Attend le retour du serveur après son redémarrage (max ~90 s). */
async function waitServerBack() {
  for (let attempt = 0; attempt < 60; attempt++) {
    await new Promise((resolve) => setTimeout(resolve, 1500))
    try {
      const response = await fetch('/api/health')
      if (response.ok) return
    } catch {
      // Serveur arrêté ou en cours de redémarrage : on réessaie.
    }
  }
  throw new Error(t('settings.updateTimeout'))
}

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

/** Overlays DAC I2S courants (noms exacts des overlays Raspberry Pi OS Trixie). */
const DAC_OVERLAYS = [
  { value: 'hifiberry-dac', label: 'HiFiBerry DAC' },
  { value: 'hifiberry-dacplus', label: 'HiFiBerry DAC+' },
  { value: 'hifiberry-dacplus-pro', label: 'HiFiBerry DAC+ Pro' },
  { value: 'hifiberry-dacplus-std', label: 'HiFiBerry DAC+ Standard' },
  { value: 'hifiberry-dac2pro', label: 'HiFiBerry DAC2 Pro' },
  { value: 'hifiberry-dacplusadc', label: 'HiFiBerry DAC+ ADC' },
  { value: 'hifiberry-dacplusadcpro', label: 'HiFiBerry DAC+ ADC Pro' },
  { value: 'hifiberry-dacplushd', label: 'HiFiBerry DAC+ HD' },
  { value: 'hifiberry-dacplusdsp', label: 'HiFiBerry DAC+ DSP' },
  { value: 'hifiberry-dac8x', label: 'HiFiBerry DAC8x' },
  { value: 'hifiberry-digi', label: 'HiFiBerry Digi (S/PDIF)' },
  { value: 'hifiberry-digi-pro', label: 'HiFiBerry Digi+ Pro' },
  { value: 'hifiberry-amp', label: 'HiFiBerry Amp (amplifié)' },
  { value: 'hifiberry-amp100', label: 'HiFiBerry Amp100' },
  { value: 'hifiberry-amp3', label: 'HiFiBerry Amp3' },
  { value: 'hifiberry-amp4pro', label: 'HiFiBerry Amp4 Pro' },
  { value: 'iqaudio-dac', label: 'IQaudio DAC' },
  { value: 'iqaudio-dacplus', label: 'IQaudio DAC+' },
  { value: 'iqaudio-codec', label: 'IQaudio Codec Zero' },
  { value: 'iqaudio-digi-wm8804-audio', label: 'IQaudio Digi+' },
  { value: 'rpi-dac', label: 'Raspberry Pi DAC' },
  { value: 'rpi-dacplus', label: 'Raspberry Pi DAC Plus' },
  { value: 'rpi-dacpro', label: 'Raspberry Pi DAC Pro' },
  { value: 'rpi-digiampplus', label: 'IQaudio DigiAMP+' },
  { value: 'rpi-codeczero', label: 'Raspberry Pi Codec Zero' },
  { value: 'allo-boss-dac-pcm512x-audio', label: 'Allo BOSS DAC' },
  { value: 'allo-boss2-dac-audio', label: 'Allo BOSS2 DAC' },
  { value: 'allo-katana-dac-audio', label: 'Allo Katana DAC' },
  { value: 'allo-piano-dac-pcm512x-audio', label: 'Allo Piano DAC' },
  { value: 'allo-piano-dac-plus-pcm512x-audio', label: 'Allo Piano DAC 2.1' },
  { value: 'allo-digione', label: 'Allo Digione (S/PDIF)' },
  { value: 'justboom-dac', label: 'JustBoom DAC' },
  { value: 'justboom-digi', label: 'JustBoom Digi (S/PDIF)' },
  { value: 'justboom-both', label: 'JustBoom DAC + Digi' },
  { value: 'pifi-dac-hd', label: 'PiFi DAC HD' },
  { value: 'pifi-dac-zero', label: 'PiFi DAC Zero' },
  { value: 'i-sabre-q2m', label: 'Audiophonics I-Sabre Q2M' },
  { value: 'superaudioboard', label: 'Super Audio Board' },
  { value: 'audioinjector-ultra', label: 'Audio Injector Ultra' },
  { value: 'audioinjector-wm8731-audio', label: 'Audio Injector WM8731' },
  { value: 'audioinjector-addons', label: 'Audio Injector Addons' },
  { value: 'audioinjector-isolated-soundcard', label: 'Audio Injector Isolated' },
  { value: 'audioinjector-bare-i2s', label: 'Audio Injector I2S direct (DIY)' },
  { value: 'audiosense-pi', label: 'AudioSense Pi' },
  { value: 'akkordion-iqdacplus', label: 'Akkordion IQaudIO DAC+' },
  { value: 'dionaudio-loco', label: 'Dion Audio Loco' },
  { value: 'dionaudio-loco-v2', label: 'Dion Audio Loco v2' },
  { value: 'interludeaudio-analog', label: 'Interlude Audio Analog' },
  { value: 'interludeaudio-digital', label: 'Interlude Audio Digital' },
  { value: 'rra-digidac1-wm8741-audio', label: 'RRA DigiDAC1 (WM8741)' },
  { value: 'wm8960-soundcard', label: 'Waveshare WM8960' },
  { value: 'chipdip-dac', label: 'ChipDip DAC' },
  { value: 'applepi-dac', label: 'ApplePi DAC' },
  { value: 'adafruit-max98357a', label: 'MAX98357A (Adafruit, amplifié)' },
] as const

const boot = ref<BootConfigStatus | null>(null)
const systemInfo = ref<SystemInfo | null>(null)
const bootError = ref<string | null>(null)
const bootAudio = ref(true)
const bootHdmi = ref(true)
const bootBt = ref(true)
const bootWifi = ref(true)
const bootLeds = ref(true)
const dacOverlay = ref('none')
const dacCustom = ref('')
const bootSaved = ref(false)

/** Sélection courante du bloc DAC, déduite de l'état géré par le serveur. */
function applyBootToForm(status: BootConfigStatus) {
  boot.value = status
  bootAudio.value = status.audio
  bootHdmi.value = status.hdmi
  bootBt.value = status.bluetooth
  bootWifi.value = status.wifi
  bootLeds.value = status.leds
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

/** Aperçu des lignes que PiOndes appliquera dans config.txt. */
const blockPreview = computed(() => {
  const dac = dacOverlayValue.value
  const lines: string[] = []
  if (dac.length > 0) {
    lines.push('dtparam=i2c_arm=on', 'dtparam=i2s=on', 'force_eeprom_read=0')
  }
  lines.push(`dtparam=audio=${bootAudio.value ? 'on' : 'off'}`)
  for (const overlay of dac) {
    lines.push(`dtoverlay=${overlay}`)
  }
  if (!bootHdmi.value) lines.push('dtoverlay=vc4-kms-v3d,nohdmi')
  if (!bootBt.value) lines.push('dtoverlay=disable-bt')
  if (!bootWifi.value) lines.push('dtoverlay=disable-wifi')
  if (!bootLeds.value) {
    lines.push('dtparam=act_led_trigger=none', 'dtparam=act_led_activelow=on')
    lines.push('dtparam=pwr_led_trigger=none', 'dtparam=pwr_led_activelow=off')
  }
  return lines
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
        hdmi: bootHdmi.value,
        bluetooth: bootBt.value,
        wifi: bootWifi.value,
        leds: bootLeds.value,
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
  // Section DSP : chargée hors du chemin principal, la courbe se dessine
  // quand les bandes sont là.
  void loadDsp().then(drawCurve)
  // Vérification des releases GitHub hors du chargement principal :
  // elle dépend du réseau externe et ne doit pas ralentir la page.
  void refreshUpdate()
})

onUnmounted(() => {
  if (dspPollTimer) clearInterval(dspPollTimer)
})

async function load() {
  loading.value = true
  error.value = null
  try {
    const [config, toolList, bootStatus, info] = await Promise.all([
      fetchConfig(),
      fetchTools(),
      fetchBootConfig(),
      fetchSystemInfo(),
    ])
    systemInfo.value = info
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
    <p v-if="systemInfo?.model" class="mt-1 text-xs text-slate-500">
      {{ t('settings.hostModel') }}
      <span class="font-medium text-slate-400">{{ systemInfo.model }}</span>
      — {{ systemInfo.hostname }}
    </p>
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
            {{ overlay.label }} ({{ overlay.value }})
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

      <fieldset class="flex flex-col gap-2">
        <legend class="text-sm font-medium text-slate-300">
          {{ t('settings.boardTogglesTitle') }}
        </legend>
        <label class="flex items-center gap-2 text-sm text-slate-300">
          <input v-model="bootHdmi" type="checkbox" class="h-4 w-4 accent-emerald-600" />
          {{ t('settings.hdmiToggle') }}
        </label>
        <p v-if="!bootHdmi" class="text-xs text-amber-400">{{ t('settings.hdmiHint') }}</p>
        <label class="flex items-center gap-2 text-sm text-slate-300">
          <input v-model="bootBt" type="checkbox" class="h-4 w-4 accent-emerald-600" />
          {{ t('settings.btToggle') }}
        </label>
        <p v-if="!bootBt" class="text-xs text-slate-400">{{ t('settings.btHint') }}</p>
        <label class="flex items-center gap-2 text-sm text-slate-300">
          <input v-model="bootWifi" type="checkbox" class="h-4 w-4 accent-emerald-600" />
          {{ t('settings.wifiToggle') }}
        </label>
        <p v-if="!bootWifi" class="text-xs text-amber-400">{{ t('settings.wifiHint') }}</p>
        <label class="flex items-center gap-2 text-sm text-slate-300">
          <input v-model="bootLeds" type="checkbox" class="h-4 w-4 accent-emerald-600" />
          {{ t('settings.ledsToggle') }}
        </label>
        <p v-if="!bootLeds" class="text-xs text-slate-400">{{ t('settings.ledsHint') }}</p>
      </fieldset>

      <div class="flex flex-col gap-1">
        <span class="text-xs text-slate-400">{{ t('settings.previewLabel') }}</span>
        <pre class="overflow-x-auto rounded border border-slate-700 bg-slate-900 px-3 py-2 font-mono text-xs leading-5 text-emerald-300">{{ blockPreview.join('\n') }}</pre>
      </div>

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

  <section :aria-label="t('settings.dspTitle')" class="mt-4 rounded-lg border border-slate-800 p-4">
    <h2 class="text-base font-medium text-slate-200">{{ t('settings.dspTitle') }}</h2>
    <p class="mt-1 text-xs text-slate-400">
      {{ t('settings.dspHint') }}
    </p>

    <div
      v-if="dspError"
      class="mt-3 rounded border border-red-500/50 bg-red-500/10 p-3 text-sm text-red-300"
    >
      {{ dspError }}
    </div>
    <p v-if="dsp?.detail" class="mt-3 text-xs text-amber-400">
      {{ t('settings.dspDetail') }} : {{ dsp.detail }}
    </p>

    <label class="mt-4 flex items-center gap-2 text-sm text-slate-300">
      <input
        v-model="dsp!.enabled"
        type="checkbox"
        class="h-4 w-4 accent-emerald-600"
        :disabled="dspBusy || dsp?.applying"
        @change="toggleDsp"
      />
      {{ t('settings.dspEnableLabel') }}
    </label>
    <p class="mt-1 text-xs text-amber-400">
      {{ t('settings.dspCutWarning') }}
    </p>
    <p v-if="dsp?.applying" class="mt-1 text-xs text-emerald-300">
      {{ t('settings.dspApplying') }}
    </p>
    <p v-else-if="dsp?.enabled" class="mt-1 text-xs text-slate-400">
      {{ dsp.active ? t('settings.dspActive') : t('settings.dspInactive') }}
    </p>

    <div class="mt-4 flex flex-col gap-2">
      <span class="text-xs text-slate-400">{{ t('settings.dspBandsTitle') }}</span>
      <label class="flex items-center gap-2 text-xs text-slate-400">
        {{ t('settings.dspPreamp') }}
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
          :aria-label="t('settings.dspKind')"
        >
          <option value="peaking">{{ t('settings.dspKindPeaking') }}</option>
          <option value="lowshelf">{{ t('settings.dspKindLowShelf') }}</option>
          <option value="highshelf">{{ t('settings.dspKindHighShelf') }}</option>
          <option value="lowpass">{{ t('settings.dspKindLowPass') }}</option>
          <option value="highpass">{{ t('settings.dspKindHighPass') }}</option>
        </select>
        <label class="flex items-center gap-1 text-xs text-slate-400">
          {{ t('settings.dspFrequency') }}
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
          {{ t('settings.dspGain') }}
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
          {{ t('settings.dspQuality') }}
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
          {{ t('settings.dspBandEnabled') }}
        </label>
        <button
          type="button"
          class="ml-auto rounded border border-slate-700 px-2 py-1 text-xs text-slate-400 hover:border-red-500 hover:text-red-400"
          @click="removeDspBand(index)"
        >
          {{ t('settings.dspRemoveBand') }}
        </button>
      </div>
      <div class="flex items-center gap-3">
        <button
          type="button"
          class="rounded border border-slate-700 px-3 py-1.5 text-sm text-slate-300 hover:border-slate-500 disabled:opacity-50"
          :disabled="dspBands.length >= 16"
          @click="addDspBand"
        >
          {{ t('settings.dspAddBand') }}
        </button>
        <button
          type="button"
          class="rounded bg-emerald-600 px-3 py-1.5 text-sm font-medium text-white hover:bg-emerald-500 disabled:opacity-50"
          :disabled="dspBusy || dsp?.applying || !dspBandsDirty"
          @click="applyDspBands"
        >
          {{ t('settings.dspApply') }}
        </button>
        <span v-if="dspSaved && !dsp?.applying" class="text-xs text-emerald-400">
          {{ t('settings.savedNote') }}
        </span>
      </div>
    </div>

    <div class="mt-4 flex flex-col gap-1">
      <span class="text-xs text-slate-400">{{ t('settings.dspCurve') }}</span>
      <canvas
        ref="curveCanvas"
        class="h-40 w-full rounded border border-slate-800 bg-slate-950"
        :aria-label="t('settings.dspCurve')"
      ></canvas>
    </div>

    <div class="mt-4 flex flex-col gap-2">
      <span class="text-xs text-slate-400">{{ t('settings.dspPresetsTitle') }}</span>
      <div class="flex flex-wrap items-center gap-2">
        <select
          v-model="dspPresetSelected"
          class="rounded border border-slate-700 bg-slate-900 px-2 py-1 text-xs text-slate-100 focus:border-emerald-500 focus:outline-none"
          :aria-label="t('settings.dspPresetSelect')"
        >
          <option value="" disabled>{{ t('settings.dspPresetSelect') }}</option>
          <option v-for="preset in dspPresets" :key="preset.name" :value="preset.name">
            {{ preset.name }} ({{ preset.bands.length }}){{ preset.builtin ? ` ${t('settings.dspPresetBuiltin')}` : '' }}
          </option>
        </select>
        <button
          type="button"
          class="rounded border border-slate-700 px-2 py-1 text-xs text-slate-300 hover:border-slate-500 disabled:opacity-50"
          :disabled="dspBusy || dsp?.applying || !dspPresetSelected"
          @click="applySelectedPreset"
        >
          {{ t('settings.dspPresetApply') }}
        </button>
        <button
          type="button"
          class="rounded border border-slate-700 px-2 py-1 text-xs text-slate-400 hover:border-red-500 hover:text-red-400 disabled:opacity-50"
          :disabled="dspBusy || !dspPresetSelected || dspPresetSelectedIsBuiltin"
          @click="deleteSelectedPreset"
        >
          {{ t('settings.dspPresetDelete') }}
        </button>
      </div>
      <div class="flex flex-wrap items-center gap-2">
        <input
          v-model="dspPresetName"
          type="text"
          :placeholder="t('settings.dspPresetNamePlaceholder')"
          class="w-40 rounded border border-slate-700 bg-slate-900 px-2 py-1 text-xs text-slate-100 focus:border-emerald-500 focus:outline-none"
        />
        <button
          type="button"
          class="rounded border border-slate-700 px-2 py-1 text-xs text-slate-300 hover:border-slate-500 disabled:opacity-50"
          :disabled="dspBusy || !dspPresetName.trim()"
          @click="saveCurrentAsPreset"
        >
          {{ t('settings.dspPresetSave') }}
        </button>
        <span v-if="dspPresetSaved" class="text-xs text-emerald-400">
          {{ t('settings.savedNote') }}
        </span>
      </div>
    </div>

    <div class="mt-4 flex flex-col gap-2">
      <span class="text-xs text-slate-400">{{ t('settings.dspApoTitle') }}</span>
      <p class="text-xs text-slate-500">{{ t('settings.dspApoHint') }}</p>
      <textarea
        v-model="dspApoText"
        rows="4"
        class="rounded border border-slate-700 bg-slate-900 px-2 py-1 font-mono text-xs text-slate-100 focus:border-emerald-500 focus:outline-none"
        :placeholder="t('settings.dspApoPlaceholder')"
      ></textarea>
      <div class="flex flex-wrap items-center gap-2">
        <button
          type="button"
          class="rounded border border-slate-700 px-2 py-1 text-xs text-slate-300 hover:border-slate-500 disabled:opacity-50"
          :disabled="!dspApoText.trim()"
          @click="analyzeApo"
        >
          {{ t('settings.dspApoAnalyze') }}
        </button>
        <button
          v-if="dspApoResult"
          type="button"
          class="rounded bg-emerald-600 px-2 py-1 text-xs font-medium text-white hover:bg-emerald-500 disabled:opacity-50"
          :disabled="dspBusy || dsp?.applying"
          @click="applyApoResult"
        >
          {{ t('settings.dspApoApply') }}
        </button>
      </div>
      <p v-if="dspApoResult" class="text-xs text-slate-400">
        {{ t('settings.dspApoResult', { bands: dspApoResult.bands.length, skipped: dspApoResult.skipped }) }}
        <span class="text-slate-200">{{ t('settings.dspPreamp') }} {{ dspApoResult.preamp }} dB</span>
      </p>
    </div>

    <div class="mt-4 flex flex-col gap-2">
      <span class="text-xs text-slate-400">{{ t('settings.dspIrTitle') }}</span>
      <p class="text-xs text-slate-500">{{ t('settings.dspIrHint') }}</p>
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
          {{ t('settings.dspIrRemove') }}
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
        {{ t('settings.dspIrEnable') }}
      </label>
      <p v-if="dsp?.ir.present && !dsp.ir.enabled" class="text-xs text-slate-500">
        {{ t('settings.dspIrEnableHint') }}
      </p>
    </div>
  </section>

  <section :aria-label="t('settings.updateTitle')" class="mt-4 rounded-lg border border-slate-800 p-4">
    <h2 class="text-base font-medium text-slate-200">{{ t('settings.updateTitle') }}</h2>
    <p class="mt-1 text-xs text-slate-400">
      {{ t('settings.updateHint') }}
    </p>
    <div v-if="update" class="mt-4 flex flex-wrap items-center gap-3 text-sm text-slate-300">
      <span>
        {{ t('settings.updateCurrent') }}
        <span class="font-mono text-slate-100">{{ update.current }}</span>
      </span>
      <span v-if="update.latest">
        {{ t('settings.updateLatest') }}
        <span class="font-mono text-slate-100">{{ update.latest }}</span>
      </span>
      <span
        v-if="update.available"
        class="rounded-full bg-emerald-500/20 px-2 py-0.5 text-xs text-emerald-300"
      >
        {{ t('settings.updateAvailable') }}
      </span>
      <span
        v-else-if="!update.detail"
        class="rounded-full bg-slate-500/20 px-2 py-0.5 text-xs text-slate-300"
      >
        {{ t('settings.updateUpToDate') }}
      </span>
    </div>
    <p v-if="update?.detail" class="mt-2 text-xs text-amber-400">
      {{ t('settings.updateCheckFailed') }} : {{ update.detail }}
    </p>
    <div class="mt-3 flex flex-wrap items-center gap-2">
      <button
        type="button"
        class="rounded border border-slate-700 px-3 py-1.5 text-sm text-slate-300 hover:border-slate-500 disabled:opacity-50"
        :disabled="updateChecking"
        @click="refreshUpdate"
      >
        {{ t('settings.updateRefresh') }}
      </button>
      <button
        v-if="update?.available"
        type="button"
        class="rounded bg-emerald-600 px-3 py-1.5 text-sm font-medium text-white hover:bg-emerald-500 disabled:opacity-50"
        :disabled="!update.asset || !update.can_install || updateStage !== 'idle'"
        @click="updateConfirming = true"
      >
        {{ t('settings.updateButton') }}
      </button>
    </div>
    <p v-if="update?.available && !update.asset" class="mt-2 text-xs text-amber-400">
      {{ t('settings.updateNoAsset') }}
    </p>
    <p v-else-if="update?.available && !update.can_install" class="mt-2 text-xs text-amber-400">
      {{ t('settings.updateUnavailable') }}
    </p>

    <!-- Confirmation, puis progression du téléchargement et du
         redémarrage : la page se recharge seule à la fin. -->
    <div
      v-if="updateConfirming || updateStage !== 'idle'"
      class="fixed inset-0 z-50 flex items-center justify-center bg-slate-950/80 p-4"
      role="dialog"
      :aria-label="t('settings.updateConfirmTitle')"
    >
      <div class="w-full max-w-sm rounded-lg border border-slate-700 bg-slate-900 p-5 shadow-xl">
        <h2 class="text-base font-medium text-slate-100">
          {{ t('settings.updateConfirmTitle') }}
        </h2>
        <template v-if="updateStage === 'idle'">
          <p class="mt-2 text-sm text-slate-400">
            {{ t('settings.updateConfirmText', { version: update?.latest ?? '?' }) }}
          </p>
          <p v-if="updateError" class="mt-2 text-sm text-red-400">{{ updateError }}</p>
          <div class="mt-4 flex justify-end gap-2">
            <button
              type="button"
              class="rounded border border-slate-700 px-3 py-1.5 text-sm text-slate-300 hover:border-slate-500"
              @click="cancelUpdate"
            >
              {{ t('settings.updateCancel') }}
            </button>
            <button
              type="button"
              class="rounded bg-emerald-600 px-3 py-1.5 text-sm font-medium text-white hover:bg-emerald-500"
              @click="doUpdate"
            >
              {{ t('settings.updateConfirm') }}
            </button>
          </div>
        </template>
        <template v-else>
          <p class="mt-2 text-sm text-amber-300">
            {{
              updateStage === 'downloading'
                ? t('settings.updateDownloading')
                : updateStage === 'applying'
                  ? t('settings.updateApplying')
                  : t('settings.updateWaiting')
            }}
          </p>
          <p v-if="updateStage === 'waiting'" class="mt-1 text-xs text-slate-500">
            {{ t('settings.updateReloadNote') }}
          </p>
        </template>
      </div>
    </div>
  </section>

  <p class="mt-4 text-xs text-slate-500">
    {{ t('settings.otherNote') }}
  </p>
</template>
