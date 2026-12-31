<script setup lang="ts">
import { computed, onMounted, reactive, ref } from 'vue'
import { useI18n } from 'vue-i18n'

import {
  applyUpdate,
  downloadUpdate,
  fetchBootConfig,
  fetchConfig,
  fetchSystemInfo,
  fetchTools,
  fetchUpdateCheck,
  fetchUpdateReleases,
  requestReboot,
  updateBootConfig,
  updateConfig,
  type AppConfig,
  type BootConfigStatus,
  type SystemInfo,
  type ToolStatus,
  type UpdateRelease,
  type UpdateStatus,
} from '@/api/client'

const { t } = useI18n({ useScope: 'global' })

/** Identifiant d'outil (API /api/tools) associé à chaque champ de chemin.
 * Le libellé affiché vient du catalogue i18n (settings.toolNames.<id>). */
const FIELDS = [
  { id: 'welle_cli', key: 'welle_cli_path' },
  { id: 'rtl_fm', key: 'fm_rtl_fm_path' },
  { id: 'redsea', key: 'fm_redsea_path' },
  { id: 'soloist', key: 'soloist_path' },
  { id: 'snapclient', key: 'snapclient_path' },
  { id: 'snapserver', key: 'snapserver_path' },
  { id: 'mpv', key: 'media_player_path' },
] as const

type PathKey = (typeof FIELDS)[number]['key']

const paths = reactive<Record<PathKey, string>>({
  welle_cli_path: '',
  fm_rtl_fm_path: '',
  fm_redsea_path: '',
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

/** Mise à jour depuis les releases GitHub : vérification à l'ouverture,
 * installation via le helper sudo piondes-update (confirmation en
 * modale, aucun mot de passe à saisir). */
const update = ref<UpdateStatus | null>(null)
const updateChecking = ref(false)
const updateConfirming = ref(false)
const updateStage = ref<'idle' | 'downloading' | 'applying' | 'waiting'>('idle')
const updateError = ref<string | null>(null)
/** Version visée par le déploiement en cours de confirmation : la
 * dernière (suivi normal) ou une version choisie (section avancée). */
const updateTargetVersion = ref<string | null>(null)
/** Section avancée : déploiement d'une version spécifique. */
const updateReleases = ref<UpdateRelease[]>([])
const updateReleasesLoading = ref(false)
const updateReleasesError = ref<string | null>(null)
const updateChosenVersion = ref('')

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

async function refreshUpdateReleases() {
  updateReleasesLoading.value = true
  updateReleasesError.value = null
  try {
    updateReleases.value = await fetchUpdateReleases()
    if (updateChosenVersion.value && !updateReleases.value.some((release) => release.version === updateChosenVersion.value)) {
      updateChosenVersion.value = ''
    }
  } catch (err) {
    updateReleasesError.value = err instanceof Error ? err.message : String(err)
  } finally {
    updateReleasesLoading.value = false
  }
}

/** Chargé à l'ouverture de la section avancée (toggle de <details>). */
async function onAdvancedToggle(event: Event) {
  if ((event.target as HTMLDetailsElement).open && !updateReleases.value.length) {
    await refreshUpdateReleases()
  }
}

function cancelUpdate() {
  updateConfirming.value = false
  updateStage.value = 'idle'
  updateError.value = null
  updateTargetVersion.value = null
}

/** Confirmation du suivi normal : dernière release. */
function confirmUpdate() {
  updateTargetVersion.value = null
  updateConfirming.value = true
}

/** Confirmation du déploiement d'une version choisie (avancé). */
function confirmChosenUpdate() {
  if (!updateChosenVersion.value) return
  updateTargetVersion.value = updateChosenVersion.value
  updateConfirming.value = true
}

async function doUpdate() {
  updateError.value = null
  const version = updateTargetVersion.value
  try {
    updateStage.value = 'downloading'
    await downloadUpdate(version ?? undefined)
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
  { value: 'hifiberry-dacplus', label: 'HiFiBerry DAC+ / PiFi DAC+ 2.0' },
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

/** Overlays acceptant `leds_off` (LED reliée à la puce PCM512x) — miroir
 * de `boot_config::LEDS_OFF_OVERLAYS` côté serveur. */
const LEDS_OFF_OVERLAYS: readonly string[] = [
  'hifiberry-adc',
  'hifiberry-amp100',
  'hifiberry-amp4pro',
  'hifiberry-dacplus',
  'hifiberry-dacplus-pro',
  'hifiberry-dacplus-std',
  'hifiberry-dacplusadc',
  'hifiberry-dacplusadcpro',
]

/** Nom d'un overlay sans ses paramètres (`nom,param,…`). */
function overlayName(overlay: string): string {
  return overlay.split(',')[0]?.trim() ?? ''
}

/** Paramètre `leds_off` actif dans la valeur d'un overlay. */
function hasLedsOffParam(overlay: string): boolean {
  return overlay
    .split(',')
    .slice(1)
    .some((param) => /^leds_off(=(true|on|1|yes|y))?$/.test(param.trim()))
}

const boot = ref<BootConfigStatus | null>(null)
const systemInfo = ref<SystemInfo | null>(null)
const bootError = ref<string | null>(null)
const bootAudio = ref(true)
const bootHdmi = ref(true)
const bootBt = ref(true)
const bootWifi = ref(true)
const bootLeds = ref(true)
const bootEthLeds = ref(true)
const bootEthLedsSupported = ref(false)
const bootDacLeds = ref(true)
const dacOverlay = ref('none')
const dacCustom = ref('')
const bootSaved = ref(false)
/** Après application : proposer le redémarrage du Pi (les changements
 * de config.txt ne prennent effet qu'au boot). */
const bootRebootOffer = ref(false)
const bootRebooting = ref(false)
const bootRebootError = ref<string | null>(null)

async function rebootAfterBoot() {
  bootRebooting.value = true
  bootRebootError.value = null
  try {
    await requestReboot()
    await waitServerBack()
    window.location.reload()
  } catch (err) {
    bootRebooting.value = false
    bootRebootError.value = err instanceof Error ? err.message : String(err)
  }
}

/** Sélection courante du bloc DAC, déduite de l'état géré par le serveur. */
function applyBootToForm(status: BootConfigStatus) {
  boot.value = status
  bootAudio.value = status.audio
  bootHdmi.value = status.hdmi
  bootBt.value = status.bluetooth
  bootWifi.value = status.wifi
  bootLeds.value = status.leds
  bootEthLeds.value = status.eth_leds
  bootEthLedsSupported.value = status.eth_leds_supported
  bootDacLeds.value = status.dac_leds ?? true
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

/** Le DAC choisi a une LED pilotable (paramètre `leds_off`). */
const dacLedsSupported = computed(() =>
  dacOverlayValue.value.some((overlay) => LEDS_OFF_OVERLAYS.includes(overlayName(overlay))),
)

/** Valeur d'overlay telle que le serveur l'écrira (`leds_off` ajouté ou
 * retiré selon la case, pour les seuls overlays qui l'acceptent). */
function overlayWithLeds(overlay: string): string {
  if (!LEDS_OFF_OVERLAYS.includes(overlayName(overlay))) return overlay
  const off = !bootDacLeds.value || hasLedsOffParam(overlay)
  const params = overlay
    .split(',')
    .filter((param, index) => index === 0 || !/^leds_off(=.*)?$/.test(param.trim()))
  if (off) params.push('leds_off')
  return params.join(',')
}

/** Aperçu des lignes que PiOndes appliquera dans config.txt. */
const blockPreview = computed(() => {
  const dac = dacOverlayValue.value
  const lines: string[] = []
  if (dac.length > 0) {
    lines.push('dtparam=i2c_arm=on', 'dtparam=i2s=on', 'force_eeprom_read=0')
  }
  lines.push(`dtparam=audio=${bootAudio.value ? 'on' : 'off'}`)
  for (const overlay of dac) {
    lines.push(`dtoverlay=${overlayWithLeds(overlay)}`)
  }
  if (!bootHdmi.value) lines.push('dtoverlay=vc4-kms-v3d,nohdmi')
  if (!bootBt.value) lines.push('dtoverlay=disable-bt')
  if (!bootWifi.value) lines.push('dtoverlay=disable-wifi')
  if (!bootLeds.value) {
    lines.push('dtparam=act_led_trigger=none', 'dtparam=pwr_led_trigger=none')
  }
  if (!bootEthLeds.value && bootEthLedsSupported.value) {
    lines.push('dtparam=eth_led0=4', 'dtparam=eth_led1=4')
  }
  return lines
})

async function saveBoot() {
  loading.value = true
  bootError.value = null
  bootSaved.value = false
  bootRebootOffer.value = false
  bootRebootError.value = null
  try {
    applyBootToForm(
      await updateBootConfig({
        audio: bootAudio.value,
        overlays: dacOverlayValue.value,
        hdmi: bootHdmi.value,
        bluetooth: bootBt.value,
        wifi: bootWifi.value,
        leds: bootLeds.value,
        eth_leds: bootEthLeds.value,
        dac_leds: bootDacLeds.value,
      }),
    )
    bootSaved.value = true
    // Les changements de config.txt ne prennent effet qu'au boot :
    // proposer le redémarrage tout de suite (helper piondes-power).
    bootRebootOffer.value = true
  } catch (err) {
    bootError.value = err instanceof Error ? err.message : String(err)
  } finally {
    loading.value = false
  }
}

onMounted(async () => {
  await load()
  // Vérification des releases GitHub hors du chargement principal :
  // elle dépend du réseau externe et ne doit pas ralentir la page.
  void refreshUpdate()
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
      <div v-if="dacLedsSupported" class="flex flex-col gap-1">
        <label class="flex items-center gap-2 text-sm text-slate-300">
          <input v-model="bootDacLeds" type="checkbox" class="h-4 w-4 accent-emerald-600" />
          {{ t('settings.dacLedsToggle') }}
        </label>
        <p class="text-xs text-slate-400">{{ t('settings.dacLedsHint') }}</p>
      </div>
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
        <label class="flex items-center gap-2 text-sm text-slate-300">
          <input
            v-model="bootEthLeds"
            type="checkbox"
            class="h-4 w-4 accent-emerald-600"
            :disabled="!bootEthLedsSupported"
          />
          {{ t('settings.ethLedsToggle') }}
        </label>
        <p v-if="!bootEthLeds" class="text-xs text-slate-400">{{ t('settings.ethLedsHint') }}</p>
        <p v-if="!bootEthLedsSupported" class="text-xs text-slate-400">{{ t('settings.ethLedsUnsupported') }}</p>
      </fieldset>

      <div class="flex flex-col gap-1">
        <span class="text-xs text-slate-400">{{ t('settings.previewLabel') }}</span>
        <pre class="overflow-x-auto rounded border border-slate-700 bg-slate-900 px-3 py-2 font-mono text-xs leading-5 text-emerald-300">{{ blockPreview.join('\n') }}</pre>
      </div>

      <p v-if="boot?.external_lines?.length" class="text-xs text-amber-400">
        {{ t('settings.externalLines') }}
        <code class="rounded bg-slate-800 px-1">{{ boot.external_lines.join(' ; ') }}</code>
      </p>

      <div class="flex flex-wrap items-center gap-3">
        <button
          type="submit"
          class="rounded bg-emerald-600 px-3 py-1.5 text-sm font-medium text-white hover:bg-emerald-500 disabled:opacity-50"
          :disabled="loading"
        >
          {{ t('settings.apply') }}
        </button>
        <span v-if="bootSaved && !bootRebooting" class="text-xs text-emerald-400">
          {{ t('settings.rebootNote') }}
        </span>
        <!-- Proposition de redémarrage après application : config.txt
             ne prend effet qu'au boot. -->
        <template v-if="bootRebootOffer">
          <button
            v-if="!bootRebooting"
            type="button"
            class="rounded bg-slate-700 px-3 py-1.5 text-sm font-medium text-white hover:bg-slate-600"
            @click="rebootAfterBoot"
          >
            {{ t('settings.bootRebootNow') }}
          </button>
          <span v-else class="text-xs text-amber-300">
            {{ t('settings.bootRebooting') }}
          </span>
        </template>
        <p v-if="bootRebootError" class="w-full text-xs text-red-400">{{ bootRebootError }}</p>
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

  <!-- id « update » : cible du bandeau de mise à jour (App.vue). -->
  <section id="update" :aria-label="t('settings.updateTitle')" class="mt-4 scroll-mt-20 rounded-lg border border-slate-800 p-4">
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
        @click="confirmUpdate()"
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

    <!-- Section avancée : déployer une version spécifique, y compris
         plus ancienne (retour arrière volontaire). -->
    <details class="mt-3 rounded border border-slate-800" @toggle="onAdvancedToggle">
      <summary class="cursor-pointer select-none px-3 py-2 text-sm text-slate-400 hover:text-slate-300">
        {{ t('settings.updateAdvanced') }}
      </summary>
      <div class="border-t border-slate-800 px-3 py-3">
        <p class="text-xs text-slate-500">{{ t('settings.updateAdvancedHint') }}</p>
        <div class="mt-2 flex flex-col gap-2 sm:flex-row sm:items-center">
          <label class="text-sm text-slate-300" for="update-version">{{ t('settings.updateVersionPick') }}</label>
          <select
            id="update-version"
            v-model="updateChosenVersion"
            class="min-w-0 flex-1 rounded border border-slate-700 bg-slate-900 px-2 py-1.5 text-sm text-slate-100 focus:border-emerald-500 focus:outline-none"
            :disabled="updateReleasesLoading || updateStage !== 'idle'"
          >
            <option v-if="updateReleasesLoading" value="" disabled>{{ t('settings.updateReleasesLoading') }}</option>
            <option v-for="release in updateReleases" :key="release.version" :value="release.version">
              {{ release.version }}{{ release.current ? ` (${t('settings.updateCurrentTag')})` : '' }}
            </option>
          </select>
          <button
            type="button"
            class="rounded bg-slate-700 px-3 py-1.5 text-sm font-medium text-white hover:bg-slate-600 disabled:opacity-50"
            :disabled="!updateChosenVersion || !update?.can_install || updateStage !== 'idle'"
            @click="confirmChosenUpdate()"
          >
            {{ t('settings.updateDeployButton') }}
          </button>
        </div>
        <p v-if="updateReleasesError" class="mt-2 text-xs text-amber-400">
          {{ t('settings.updateReleasesFailed') }} : {{ updateReleasesError }}
        </p>
      </div>
    </details>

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
            {{ t('settings.updateConfirmText', { version: updateTargetVersion ?? update?.latest ?? '?' }) }}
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
