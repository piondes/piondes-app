<script setup lang="ts">
import { computed, onMounted, onUnmounted, ref } from 'vue'
import { useRoute, RouterLink, RouterView } from 'vue-router'
import { useI18n } from 'vue-i18n'

import { connectRealtime } from '@/composables/useEvents'
import { LOCALES, LOCALE_FLAGS, persistLocale, type Locale } from '@/i18n'
import { fetchAlarms, fetchDevices, fetchPoweroff, fetchUpdateCheck, requestPoweroff, requestReboot, requestServiceRestart, snoozeRingingAlarm, stopRingingAlarm, type AlarmRinging, type DiscoveredDevice, type PoweroffStatus } from '@/api/client'
import { useSourcesStore } from '@/stores/sources'

const store = useSourcesStore()
const route = useRoute()
const { t, locale } = useI18n({ useScope: 'global' })

/** Change la langue et persiste le choix dans le navigateur. */
function switchLocale(value: string) {
  if ((LOCALES as readonly string[]).includes(value)) {
    locale.value = value
    persistLocale(value as Locale)
  }
}

// Largeur d'écran : sur téléphone, le sélecteur de langue n'affiche que
// les drapeaux (le texte FR/EN reprend à partir de sm).
const wide = ref(window.matchMedia('(min-width: 640px)').matches)
onMounted(() => {
  const query = window.matchMedia('(min-width: 640px)')
  query.addEventListener('change', (event) => (wide.value = event.matches))
})
/** Libellé d'une option : drapeau seul sur mobile, drapeau + code en sm+. */
function localeLabel(option: Locale) {
  return wide.value
    ? `${LOCALE_FLAGS[option]} ${option.toUpperCase()}`
    : LOCALE_FLAGS[option]
}

// Volume global : pendant le drag, la valeur affichée reste locale —
// une resynchronisation serveur ne doit pas faire « sauter » le curseur
// sous le doigt de l'utilisateur.
const draggingVolume = ref(false)
const draggedVolume = ref(50)
let volumeSendTimer: ReturnType<typeof setTimeout> | null = null

// Switcher multi-Pi : le titre ouvre la liste des autres piondes
// découverts sur le réseau (SSDP, ~2 s). Les résultats sont gardés
// tant que le menu reste fermé, la découverte ne repart pas de zéro
// à chaque ouverture.
const switcherOpen = ref(false)
const devices = ref<DiscoveredDevice[]>([])
const discovering = ref(false)
const discoverError = ref<string | null>(null)

async function openSwitcher() {
  if (switcherOpen.value) {
    switcherOpen.value = false
    return
  }
  switcherOpen.value = true
  discovering.value = true
  discoverError.value = null
  try {
    devices.value = await fetchDevices()
  } catch (err) {
    discoverError.value = err instanceof Error ? err.message : String(err)
  } finally {
    discovering.value = false
  }
}

/** Bascule vers un autre piondes : navigation vers son interface web. */
function switchToDevice(device: DiscoveredDevice) {
  window.location.assign(`http://${device.ip}:${device.web_port}/`)
}

/** Lieu de ce Pi, affiché à côté du titre s'il est configuré. */
const roomLabel = computed(() => store.config?.device_location?.trim() || null)

const volume = computed({
  get: () => (draggingVolume.value ? draggedVolume.value : store.config?.volume ?? 50),
  set: (value: number) => {
    draggedVolume.value = value
    // Débondé : un PATCH par pixel de drag inonderait le serveur et
    // déclencherait autant d'événements temps réel.
    if (volumeSendTimer) clearTimeout(volumeSendTimer)
    volumeSendTimer = setTimeout(() => void store.setVolume(value), 120)
  },
})

/** Boutons −/+ de l'en-tête : pas de 5 % (confort tactile sur mobile). */
const VOLUME_STEP = 5
function nudgeVolume(delta: number) {
  volume.value = Math.min(100, Math.max(0, volume.value + delta))
}

// Événements serveur : resynchronisation débondée et silencieuse — les
// rafales d'événements coalescées (ou non) ne font pas clignoter l'UI.
let resyncTimer: ReturnType<typeof setTimeout> | null = null
function scheduleResync() {
  if (resyncTimer) clearTimeout(resyncTimer)
  resyncTimer = setTimeout(() => void store.resync(), 300)
}

let realtime: { close: () => void } | null = null

// Arrêt / redémarrage du Pi et du service : bouton dans l'en-tête
// (masqué si le helper root n'est pas installé), confirmation
// obligatoire avant le déclenchement.
const poweroff = ref<PoweroffStatus | null>(null)
const poweroffConfirming = ref(false)
/** Action en cours : poweroff (l'interface reste bloquée dessus),
 * reboot ou service (attendre le retour du serveur puis recharger). */
const powerPending = ref<'poweroff' | 'reboot' | 'service' | null>(null)
const poweroffError = ref<string | null>(null)

async function doPowerAction(action: 'poweroff' | 'reboot' | 'service') {
  poweroffError.value = null
  try {
    if (action === 'poweroff') {
      powerPending.value = 'poweroff'
      await requestPoweroff()
      // Le Pi s'éteint : l'interface reste sur l'écran d'extinction,
      // la connexion temps réel se coupera d'elle-même.
    } else if (action === 'reboot') {
      powerPending.value = 'reboot'
      await requestReboot()
      await waitServerBack()
      window.location.reload()
    } else {
      powerPending.value = 'service'
      await requestServiceRestart()
      await waitServerBack()
      window.location.reload()
    }
  } catch (err) {
    poweroffError.value = err instanceof Error ? err.message : String(err)
    powerPending.value = null
  }
}

/** Attend le retour du serveur après redémarrage (Pi ou service,
 * max ~2 min pour un boot complet). */
async function waitServerBack() {
  for (let attempt = 0; attempt < 80; attempt++) {
    await new Promise((resolve) => setTimeout(resolve, 1500))
    try {
      const response = await fetch('/api/health')
      if (response.ok) return
    } catch {
      // Serveur arrêté ou en cours de redémarrage : on réessaie.
    }
  }
  throw new Error(t('app.powerNotBack'))
}

// Réveil en cours : bannière sous l'en-tête, quel que soit l'onglet —
// le serveur pousse alarm_changed au déclenchement.
const ringing = ref<AlarmRinging | null>(null)
const ringingPending = ref(false)

async function refreshRinging() {
  try {
    const alarms = await fetchAlarms()
    ringing.value = alarms.ringing
  } catch {
    ringing.value = null
  }
}

async function stopRinging() {
  ringingPending.value = true
  try {
    await stopRingingAlarm()
    await refreshRinging()
  } catch {
    // La bannière se resynchronisera au prochain événement.
  } finally {
    ringingPending.value = false
  }
}

async function snoozeRinging() {
  ringingPending.value = true
  try {
    await snoozeRingingAlarm()
    await refreshRinging()
  } catch {
    // Idem.
  } finally {
    ringingPending.value = false
  }
}

// Bandeau de mise à jour : une seule vérification silencieuse au
// chargement — en échec réseau il ne s'affiche pas (le bloc Mise à
// jour des Réglages reste la référence complète, avec rafraîchissement).
const updateVersion = ref<string | null>(null)
const updateBannerDismissed = ref(false)

async function checkUpdateBanner() {
  try {
    const status = await fetchUpdateCheck()
    if (status.available && status.latest) updateVersion.value = status.latest
  } catch {
    // Pas de bandeau si la vérification échoue.
  }
}

onMounted(async () => {
  await store.load()
  fetchPoweroff()
    .then((status) => (poweroff.value = status))
    .catch(() => (poweroff.value = null))
  void refreshRinging()
  void checkUpdateBanner()
  realtime = connectRealtime({
    onInit: (config, sources) => store.applySnapshot(config, sources),
    onEvent: (event) => {
      scheduleResync()
      if (event.type === 'alarm_changed') void refreshRinging()
    },
  })
})

onUnmounted(() => {
  realtime?.close()
  if (resyncTimer) clearTimeout(resyncTimer)
  if (volumeSendTimer) clearTimeout(volumeSendTimer)
})
</script>

<template>
  <div class="min-h-screen bg-slate-950 text-slate-100">
    <!-- Bandeau de mise à jour : discret, masqué sur les Réglages (la
         section Mise à jour y est déjà) et refermable manuellement. -->
    <div
      v-if="updateVersion && route.path !== '/settings' && !updateBannerDismissed"
      class="flex items-center justify-center gap-2 border-b border-emerald-500/30 bg-emerald-600/15 px-4 py-1.5 text-xs text-emerald-300"
      role="status"
    >
      <span class="hidden sm:inline">{{ t('app.updateBanner', { version: updateVersion }) }}</span>
      <span class="sm:hidden">{{ t('app.updateBannerShort', { version: updateVersion }) }}</span>
      <RouterLink
        :to="{ path: '/settings', hash: '#update' }"
        class="font-medium text-emerald-200 underline decoration-emerald-400/50 underline-offset-2 hover:text-emerald-100"
      >
        {{ t('app.updateBannerAction') }}
      </RouterLink>
      <button
        type="button"
        class="px-1 text-slate-500 hover:text-slate-300"
        :aria-label="t('app.updateBannerDismiss')"
        @click="updateBannerDismissed = true"
      >×</button>
    </div>
    <header class="border-b border-slate-800">
      <div class="mx-auto flex max-w-3xl flex-wrap items-center gap-x-2 gap-y-2 p-4 sm:gap-x-4">
        <div class="flex min-w-0 items-center gap-2 sm:gap-4">
          <RouterLink
            v-if="route.path !== '/'"
            to="/"
            class="flex h-7 w-7 shrink-0 items-center justify-center rounded border border-slate-700 bg-slate-900 text-slate-300 transition hover:border-emerald-500/60 hover:text-emerald-400 active:scale-95"
            :aria-label="t('app.menu')"
            :title="t('app.menu')"
          >
            <svg viewBox="0 0 24 24" class="h-4 w-4" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="m15 18-6-6 6-6"/></svg>
          </RouterLink>
          <div class="relative">
            <!-- Ferme le menu au clic extérieur (sous le panneau, z-40). -->
            <div
              v-if="switcherOpen"
              class="fixed inset-0 z-40"
              aria-hidden="true"
              @click="switcherOpen = false"
            ></div>
            <button
              type="button"
              class="flex min-w-0 items-center gap-1.5 text-base font-semibold transition hover:text-emerald-400 sm:text-lg sm:tracking-wide"
              :aria-label="t('app.switchDevice')"
              :aria-expanded="switcherOpen"
              @click="openSwitcher"
            >
              <img src="/icons/inconpiondes.png" alt="" class="h-4 w-4 shrink-0 rounded-[5px]" aria-hidden="true" />
              <span class="min-w-0 max-w-36 truncate sm:max-w-none">PiOndes<template v-if="roomLabel"> · {{ roomLabel }}</template></span>
              <svg viewBox="0 0 24 24" class="h-3.5 w-3.5 shrink-0 text-slate-500" fill="none" stroke="currentColor" stroke-width="2.5" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="m6 9 6 6 6-6"/></svg>
            </button>
            <div
              v-if="switcherOpen"
              class="absolute left-0 top-full z-50 mt-2 w-64 rounded-lg border border-slate-700 bg-slate-900 py-1.5 shadow-xl"
              role="menu"
              :aria-label="t('app.otherDevices')"
            >
              <p class="px-3.5 pb-1 pt-1 text-xs font-medium uppercase tracking-wide text-slate-500">
                {{ t('app.otherDevices') }}
              </p>
              <p v-if="discovering" class="px-3.5 py-2 text-sm text-slate-400">
                {{ t('app.discovering') }}
              </p>
              <p v-else-if="discoverError" class="px-3.5 py-2 text-sm text-red-400" :title="discoverError">
                {{ t('app.discoveryFailed') }}
              </p>
              <p v-else-if="devices.length === 0" class="px-3.5 py-2 text-sm text-slate-400">
                {{ t('app.noOtherDevices') }}
              </p>
              <button
                v-for="device in devices"
                :key="device.uuid"
                type="button"
                class="block w-full px-3.5 py-2 text-left text-sm text-slate-200 transition hover:bg-slate-800"
                role="menuitem"
                @click="switchToDevice(device)"
              >
                <span class="font-medium">{{ device.room || device.name }}</span>
                <span v-if="device.room" class="text-slate-500"> · {{ device.name }}</span>
                <span class="block text-xs text-slate-500">{{ device.ip }}</span>
              </button>
            </div>
          </div>
        </div>
        <div class="ml-auto flex items-center gap-2 sm:gap-3">
          <select
            :value="locale"
            :aria-label="t('app.language')"
            class="rounded border border-slate-700 bg-slate-900 px-1.5 py-1 text-xs text-slate-300 focus:border-emerald-500 focus:outline-none"
            @change="switchLocale(($event.target as HTMLSelectElement).value)"
          >
            <option v-for="option in LOCALES" :key="option" :value="option">
              {{ localeLabel(option) }}
            </option>
          </select>
          <RouterLink
            v-if="route.path !== '/settings'"
            to="/settings"
            class="flex h-7 w-7 shrink-0 items-center justify-center rounded border border-slate-700 bg-slate-900 text-slate-300 transition hover:border-emerald-500/60 hover:text-emerald-400 active:scale-95"
            :aria-label="t('app.settings')"
            :title="t('app.settings')"
          >
            <svg viewBox="0 0 24 24" class="h-4 w-4" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
              <path d="M12.22 2h-.44a2 2 0 0 0-2 2v.18a2 2 0 0 1-1 1.73l-.43.25a2 2 0 0 1-2 0l-.15-.08a2 2 0 0 0-2.73.73l-.22.38a2 2 0 0 0 .73 2.73l.15.1a2 2 0 0 1 1 1.72v.51a2 2 0 0 1-1 1.74l-.15.09a2 2 0 0 0-.73 2.73l.22.38a2 2 0 0 0 2.73.73l.15-.08a2 2 0 0 1 2 0l.43.25a2 2 0 0 1 1 1.73V20a2 2 0 0 0 2 2h.44a2 2 0 0 0 2-2v-.18a2 2 0 0 1 1-1.73l.43-.25a2 2 0 0 1 2 0l.15.08a2 2 0 0 0 2.73-.73l.22-.39a2 2 0 0 0-.73-2.73l-.15-.08a2 2 0 0 1-1-1.74v-.5a2 2 0 0 1 1-1.74l.15-.09a2 2 0 0 0 .73-2.73l-.22-.38a2 2 0 0 0-2.73-.73l-.15.08a2 2 0 0 1-2 0l-.43-.25a2 2 0 0 1-1-1.73V4a2 2 0 0 0-2-2z" />
              <circle cx="12" cy="12" r="3" />
            </svg>
          </RouterLink>
          <button
            v-if="poweroff?.available && !powerPending"
            type="button"
            class="flex h-7 w-7 shrink-0 items-center justify-center rounded border border-slate-700 bg-slate-900 text-slate-300 transition hover:border-red-400/60 hover:text-red-400 active:scale-95"
            :aria-label="t('app.powerLabel')"
            :title="t('app.powerLabel')"
            @click="poweroffConfirming = true"
          >
            <svg viewBox="0 0 24 24" class="h-4 w-4" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" aria-hidden="true">
              <path d="M12 2v9" />
              <path d="M18.4 6.6a9 9 0 1 1-12.8 0" />
            </svg>
          </button>
          <template v-if="store.loading">
            <span class="hidden text-sm text-slate-400 sm:inline">{{ t('common.loading') }}</span>
            <span class="h-2 w-2 shrink-0 rounded-full bg-slate-400 sm:hidden" :title="t('common.loading')"></span>
          </template>
          <template v-else-if="store.error">
            <span class="hidden text-sm text-red-400 sm:inline" :title="store.error">{{ t('common.offline') }}</span>
            <span class="h-2 w-2 shrink-0 rounded-full bg-red-400 sm:hidden" :title="t('common.offline')"></span>
          </template>
          <template v-else>
            <span class="hidden text-sm text-emerald-400 sm:inline">{{ t('common.online') }}</span>
            <span class="h-2 w-2 shrink-0 rounded-full bg-emerald-400 sm:hidden" :title="t('common.online')"></span>
          </template>
        </div>
        <div
          v-if="store.config"
          class="order-last flex w-full items-center gap-1 sm:order-none sm:w-auto"
          :aria-label="t('app.volume')"
        >
          <button
            type="button"
            class="h-7 w-7 shrink-0 rounded border border-slate-700 bg-slate-900 text-sm text-slate-300 transition hover:text-emerald-400 active:scale-95"
            :aria-label="t('app.volumeDown')"
            @click="nudgeVolume(-VOLUME_STEP)"
          >−</button>
          <input
            id="global-volume"
            v-model.number="volume"
            type="range"
            min="0"
            max="100"
            class="min-w-0 flex-1 accent-emerald-500 sm:w-44 sm:flex-none"
            :aria-label="t('app.volume')"
            @pointerdown="draggingVolume = true"
            @pointerup="draggingVolume = false"
            @pointercancel="draggingVolume = false"
            @change="draggingVolume = false"
          >
          <button
            type="button"
            class="h-7 w-7 shrink-0 rounded border border-slate-700 bg-slate-900 text-sm text-slate-300 transition hover:text-emerald-400 active:scale-95"
            :aria-label="t('app.volumeUp')"
            @click="nudgeVolume(VOLUME_STEP)"
          >+</button>
          <span class="w-8 shrink-0 text-right text-xs tabular-nums text-slate-400">{{ volume }}</span>
        </div>
      </div>
    </header>

    <!-- Réveil en cours : visible quel que soit l'onglet. -->
    <div v-if="ringing" class="border-b border-amber-500/60 bg-amber-500/10" role="alert">
      <div class="mx-auto flex max-w-3xl flex-wrap items-center justify-between gap-3 p-4">
        <p class="min-w-0 text-sm text-amber-300">
          {{ t('alarm.ringingTitle') }} ·
          <span class="font-semibold text-slate-100">{{ ringing.alarm.station_name }}</span>
        </p>
        <div class="flex shrink-0 gap-2">
          <button
            type="button"
            class="rounded border border-slate-600 px-3 py-1.5 text-sm text-slate-200 transition hover:border-slate-400 disabled:opacity-50"
            :disabled="ringingPending"
            @click="snoozeRinging"
          >
            {{ t('alarm.snooze') }}
          </button>
          <button
            type="button"
            class="rounded bg-amber-600 px-3 py-1.5 text-sm font-medium text-white transition hover:bg-amber-500 disabled:opacity-50"
            :disabled="ringingPending"
            @click="stopRinging"
          >
            {{ t('alarm.stop') }}
          </button>
        </div>
      </div>
    </div>
    <main class="mx-auto max-w-3xl p-4">
      <RouterView />
    </main>

    <!-- Confirmation d'arrêt / redémarrage : rien sans un clic
         explicite. Trois actions : éteindre le Pi, le redémarrer,
         ou ne redémarrer que le service piondes. -->
    <div
      v-if="poweroffConfirming || powerPending"
      class="fixed inset-0 z-50 flex items-center justify-center bg-slate-950/80 p-4"
      role="dialog"
      :aria-label="t('app.powerConfirmTitle')"
    >
      <div class="w-full max-w-sm rounded-lg border border-slate-700 bg-slate-900 p-5 shadow-xl">
        <template v-if="powerPending">
          <h2 class="text-base font-medium text-slate-100">
            {{ t('app.powerConfirmTitle') }}
          </h2>
          <p class="mt-2 text-sm text-amber-300">
            {{ powerPending === 'poweroff'
              ? t('app.powerInProgress')
              : powerPending === 'reboot'
                ? t('app.powerRebooting')
                : t('app.powerServiceRestarting') }}
          </p>
          <p v-if="powerPending !== 'poweroff'" class="mt-1 text-xs text-slate-500">
            {{ t('app.powerBackNote') }}
          </p>
          <p v-if="poweroffError" class="mt-2 text-sm text-red-400">{{ poweroffError }}</p>
        </template>
        <template v-else>
          <h2 class="text-base font-medium text-slate-100">
            {{ t('app.powerConfirmTitle') }}
          </h2>
          <p class="mt-2 text-sm text-slate-400">
            {{ t('app.powerConfirmText') }}
          </p>
          <p v-if="poweroffError" class="mt-2 text-sm text-red-400">{{ poweroffError }}</p>
          <div class="mt-4 flex flex-col gap-2">
            <button
              type="button"
              class="w-full rounded bg-red-600 px-3 py-1.5 text-sm font-medium text-white hover:bg-red-500"
              @click="doPowerAction('poweroff')"
            >
              {{ t('app.powerConfirm') }}
            </button>
            <button
              type="button"
              class="w-full rounded bg-slate-700 px-3 py-1.5 text-sm font-medium text-white hover:bg-slate-600"
              @click="doPowerAction('reboot')"
            >
              {{ t('app.powerReboot') }}
            </button>
            <button
              type="button"
              class="w-full rounded border border-slate-600 px-3 py-1.5 text-sm text-slate-200 hover:border-slate-400"
              @click="doPowerAction('service')"
            >
              {{ t('app.powerServiceRestart') }}
            </button>
            <button
              type="button"
              class="mt-1 rounded border border-slate-700 px-3 py-1.5 text-sm text-slate-300 hover:border-slate-500"
              @click="poweroffConfirming = false"
            >
              {{ t('app.powerCancel') }}
            </button>
          </div>
        </template>
      </div>
    </div>
  </div>
</template>
