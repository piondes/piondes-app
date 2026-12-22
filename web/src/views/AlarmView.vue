<script setup lang="ts">
import { computed, onMounted, onUnmounted, ref } from 'vue'
import { useI18n } from 'vue-i18n'

import {
  cancelSleepTimer,
  createAlarm,
  deleteAlarm,
  fetchAlarms,
  fetchDabFavorites,
  fetchRadioStations,
  setSleepTimer,
  snoozeRingingAlarm,
  stopRingingAlarm,
  testAlarm,
  updateAlarm,
  type Alarm,
  type AlarmSource,
  type AlarmsResponse,
  type DabFavorite,
  type RadioStation,
} from '@/api/client'

const { t } = useI18n({ useScope: 'global' })

const data = ref<AlarmsResponse | null>(null)
const error = ref<string | null>(null)
const pending = ref(false)
let pollTimer: ReturnType<typeof setInterval> | null = null

// Favoris disponibles pour la station d'un réveil (DAB+ + internet).
const dabFavorites = ref<DabFavorite[]>([])
const radioFavorites = ref<RadioStation[]>([])

async function load() {
  try {
    const response = await fetchAlarms()
    data.value = response
    // Décalage horloge serveur/appareil : l'heure serveur avance en
    // direct (tick local) et une dérive notable est signalée — un réveil
    // programmé sur un Pi à la mauvaise heure ne sonnera pas au bon moment.
    const serverNow = new Date(response.now).getTime()
    if (Number.isFinite(serverNow)) {
      serverOffsetMs.value = serverNow - Date.now()
    }
    error.value = null
  } catch (err) {
    error.value = err instanceof Error ? err.message : String(err)
  }
}

/** Heure du serveur affichée (mise à jour chaque seconde via le tick). */
const serverOffsetMs = ref(0)
const serverClock = ref('')
/** Jour de la semaine côté serveur (dérive de date = réveil le mauvais jour). */
const serverDay = ref('')
/** Dérive notable (minutes) : au-delà de 90 s, on prévient. */
const serverDriftMinutes = computed(() => {
  const minutes = Math.round(Math.abs(serverOffsetMs.value) / 60_000)
  return minutes >= 1.5 ? minutes : 0
})

function tickServerClock() {
  const now = new Date(Date.now() + serverOffsetMs.value)
  serverClock.value = now.toLocaleTimeString(undefined, {
    hour: '2-digit',
    minute: '2-digit',
    second: '2-digit',
  })
  serverDay.value = now.toLocaleDateString(undefined, { weekday: 'long', day: 'numeric', month: 'long' })
}

onMounted(async () => {
  await load()
  pollTimer = setInterval(() => {
    void load()
  }, 5000)
  try {
    const [dab, radio] = await Promise.all([fetchDabFavorites(), fetchRadioStations()])
    dabFavorites.value = dab
    radioFavorites.value = radio.filter((station) => station.favorite)
  } catch {
    // Les favoris se rechargeront à la prochaine visite de la vue.
  }
})

onUnmounted(() => {
  if (pollTimer) clearInterval(pollTimer)
})

// --- Réveil en cours ---

async function stopRinging() {
  pending.value = true
  try {
    await stopRingingAlarm()
    await load()
  } catch (err) {
    error.value = err instanceof Error ? err.message : String(err)
  } finally {
    pending.value = false
  }
}

async function snooze() {
  pending.value = true
  try {
    await snoozeRingingAlarm()
    await load()
  } catch (err) {
    error.value = err instanceof Error ? err.message : String(err)
  } finally {
    pending.value = false
  }
}

// --- Formulaire de création/modification ---

interface FormState {
  id: string | null
  label: string
  time: string
  days: number[]
  source: AlarmSource
  station: string
  volume: number
  fade: boolean
}

const form = ref<FormState | null>(null)

function newForm() {
  const time = '07:00'
  form.value = {
    id: null,
    label: '',
    time,
    days: [1, 2, 3, 4, 5],
    source: 'dab',
    station: '',
    volume: 30,
    fade: true,
  }
}

function editForm(alarm: Alarm) {
  const station =
    alarm.source === 'dab'
      ? `dab:${alarm.dab_channel}:${alarm.dab_sid}`
      : `radio:${alarm.radio_url}`
  form.value = {
    id: alarm.id,
    label: alarm.label,
    time: `${String(alarm.hour).padStart(2, '0')}:${String(alarm.minute).padStart(2, '0')}`,
    days: [...alarm.days],
    source: alarm.source,
    station,
    volume: alarm.volume,
    fade: alarm.fade,
  }
}

/** Ordre des jours affichés : lundi … dimanche. */
const WEEK_DAYS = [1, 2, 3, 4, 5, 6, 0]

const DAY_LABELS: Record<number, string> = {
  0: 'D',
  1: 'L',
  2: 'M',
  3: 'M',
  4: 'J',
  5: 'V',
  6: 'S',
}

const DAY_NAMES: Record<number, string> = {
  0: 'dimanche',
  1: 'lundi',
  2: 'mardi',
  3: 'mercredi',
  4: 'jeudi',
  5: 'vendredi',
  6: 'samedi',
}

function toggleDay(day: number) {
  if (!form.value) return
  const days = new Set(form.value.days)
  if (days.has(day)) days.delete(day)
  else days.add(day)
  form.value.days = [...days].sort((a, b) => a - b)
}

/** Options du sélecteur de station : uniquement les favoris. */
const stationOptions = computed(() => [
  ...dabFavorites.value.map((favorite) => ({
    value: `dab:${favorite.channel}:${favorite.sid}`,
    label: favorite.label,
    group: t('alarm.dabGroup'),
  })),
  ...radioFavorites.value.map((station) => ({
    value: `radio:${station.url}`,
    label: station.name,
    group: t('alarm.radioGroup'),
  })),
])

const stationMissing = computed(() => stationOptions.value.length === 0)

async function saveForm() {
  if (!form.value) return
  const [hour, minute] = form.value.time.split(':').map(Number)
  if (hour === undefined || minute === undefined) {
    error.value = t('alarm.invalidTime')
    return
  }
  // La station détermine la source (liste éventuellement vide au premier
  // chargement : le champ est requis côté serveur de toute façon).
  const [kind, first, second] = form.value.station.split(':')
  const source: AlarmSource = kind === 'radio' ? 'radio' : 'dab'
  const request = {
    label: form.value.label,
    hour,
    minute,
    days: form.value.days,
    enabled: true,
    source,
    station_name: '',
    dab_channel: source === 'dab' ? first : null,
    dab_sid: source === 'dab' ? second : null,
    radio_url: source === 'radio' ? form.value.station.slice('radio:'.length) : null,
    volume: form.value.volume,
    fade: form.value.fade,
  }
  // Le libellé de la station vient de l'option sélectionnée.
  const option = stationOptions.value.find((o) => o.value === form.value?.station)
  request.station_name = option?.label ?? ''
  pending.value = true
  try {
    if (form.value.id) await updateAlarm(form.value.id, request)
    else await createAlarm(request)
    form.value = null
    error.value = null
    await load()
  } catch (err) {
    error.value = err instanceof Error ? err.message : String(err)
  } finally {
    pending.value = false
  }
}

async function removeAlarm(alarm: Alarm) {
  pending.value = true
  try {
    await deleteAlarm(alarm.id)
    if (form.value?.id === alarm.id) form.value = null
    error.value = null
    await load()
  } catch (err) {
    error.value = err instanceof Error ? err.message : String(err)
  } finally {
    pending.value = false
  }
}

async function tryAlarm(alarm: Alarm) {
  pending.value = true
  try {
    await testAlarm(alarm.id)
    error.value = null
    await load()
  } catch (err) {
    error.value = err instanceof Error ? err.message : String(err)
  } finally {
    pending.value = false
  }
}

// --- Affichage ---

function twoDigits(value: number): string {
  return String(value).padStart(2, '0')
}

function alarmTime(alarm: Alarm): string {
  return `${twoDigits(alarm.hour)}:${twoDigits(alarm.minute)}`
}

function daysLabel(alarm: Alarm): string {
  if (alarm.days.length === 0) return t('alarm.once')
  if (alarm.days.length === 5 && [1, 2, 3, 4, 5].every((d) => alarm.days.includes(d)))
    return t('alarm.weekdays')
  if (alarm.days.length === 2 && alarm.days.includes(6) && alarm.days.includes(0))
    return t('alarm.weekend')
  return alarm.days.map((d) => DAY_NAMES[d]).join(', ')
}

function nextTrigger(alarm: Alarm): string | null {
  const raw = data.value?.next_trigger[alarm.id]
  if (!raw) return null
  const date = new Date(raw)
  return date.toLocaleString(undefined, {
    weekday: 'short',
    day: 'numeric',
    month: 'short',
    hour: '2-digit',
    minute: '2-digit',
  })
}

// --- Sleep timer ---

const SLEEP_PRESETS = [15, 30, 45, 60, 90]
const sleepMinutes = ref(30)
const sleepCountdown = ref('')

function tickSleepCountdown() {
  tickServerClock()
  const sleep = data.value?.sleep
  if (!sleep) {
    sleepCountdown.value = ''
    return
  }
  const remaining = sleep.remaining_seconds
  const minutes = Math.floor(remaining / 60)
  const seconds = remaining % 60
  sleepCountdown.value = `${minutes}:${twoDigits(seconds)}`
}

async function startSleep(minutes: number) {
  pending.value = true
  try {
    await setSleepTimer(minutes)
    await load()
    error.value = null
  } catch (err) {
    error.value = err instanceof Error ? err.message : String(err)
  } finally {
    pending.value = false
  }
}

async function stopSleep() {
  pending.value = true
  try {
    await cancelSleepTimer()
    await load()
    error.value = null
  } catch (err) {
    error.value = err instanceof Error ? err.message : String(err)
  } finally {
    pending.value = false
  }
}

// Compte à rebours rafraîchi chaque seconde à partir de l'état serveur.
let countdownTimer: ReturnType<typeof setInterval> | null = null
onMounted(() => {
  tickServerClock()
  countdownTimer = setInterval(tickSleepCountdown, 1000)
})
onUnmounted(() => {
  if (countdownTimer) clearInterval(countdownTimer)
})
</script>

<template>
  <div v-if="error" class="mb-4 rounded border border-red-500/50 bg-red-500/10 p-3 text-sm text-red-300">
    {{ error }}
  </div>

  <section :aria-label="t('alarm.title')" class="space-y-4">
    <!-- Réveil en cours : coupure prioritaire sur tout le reste. -->
    <div
      v-if="data?.ringing"
      class="rounded-lg border border-amber-500/60 bg-amber-500/10 p-4"
      role="alert"
    >
      <div class="flex flex-wrap items-center justify-between gap-3">
        <div>
          <p class="text-sm font-medium text-amber-300">{{ t('alarm.ringingTitle') }}</p>
          <p class="mt-1 text-lg font-semibold">{{ data.ringing.alarm.station_name }}</p>
        </div>
        <div class="flex gap-2">
          <button
            type="button"
            class="rounded border border-slate-600 px-3 py-1.5 text-sm text-slate-200 transition hover:border-slate-400 disabled:opacity-50"
            :disabled="pending"
            @click="snooze"
          >
            {{ t('alarm.snooze') }}
          </button>
          <button
            type="button"
            class="rounded bg-amber-600 px-3 py-1.5 text-sm font-medium text-white transition hover:bg-amber-500 disabled:opacity-50"
            :disabled="pending"
            @click="stopRinging"
          >
            {{ t('alarm.stop') }}
          </button>
        </div>
      </div>
    </div>

    <div class="flex items-center justify-between gap-4">
      <div>
        <h2 class="text-base font-medium">{{ t('alarm.title') }}</h2>
        <p class="mt-1 text-sm text-slate-400">{{ t('alarm.subtitle') }}</p>
      </div>
      <div class="shrink-0 text-right">
        <p class="text-xs text-slate-500">{{ t('alarm.serverTime') }}</p>
        <p class="font-semibold tabular-nums text-slate-200">{{ serverClock }}</p>
        <p class="text-xs capitalize text-slate-400">{{ serverDay }}</p>
      </div>
      <button
        type="button"
        class="shrink-0 rounded bg-emerald-600 px-3 py-1.5 text-sm font-medium text-white transition hover:bg-emerald-500 disabled:opacity-50"
        :disabled="pending || stationMissing"
        @click="newForm"
      >
        {{ t('alarm.new') }}
      </button>
    </div>

    <p v-if="stationMissing" class="rounded border border-amber-500/50 bg-amber-500/10 p-3 text-xs text-amber-300">
      {{ t('alarm.noFavorites') }}
    </p>
    <p v-if="serverDriftMinutes" class="rounded border border-amber-500/50 bg-amber-500/10 p-3 text-xs text-amber-300">
      {{ t('alarm.clockDrift', { minutes: serverDriftMinutes }) }}
    </p>

    <!-- Formulaire de création/modification -->
    <div v-if="form" class="rounded-lg border border-slate-800 bg-slate-900/50 p-4">
      <h3 class="text-sm font-medium text-slate-300">
        {{ form.id ? t('alarm.editTitle') : t('alarm.newTitle') }}
      </h3>

      <div class="mt-3 grid grid-cols-1 gap-3 sm:grid-cols-2">
        <div>
          <label for="alarm-label" class="block text-xs text-slate-400">{{ t('alarm.label') }}</label>
          <input
            id="alarm-label"
            v-model="form.label"
            type="text"
            class="mt-1 w-full rounded border border-slate-700 bg-slate-900 px-3 py-1.5 text-sm text-slate-100 focus:border-emerald-500 focus:outline-none"
            :placeholder="t('alarm.labelPlaceholder')"
          >
        </div>
        <div>
          <label for="alarm-time" class="block text-xs text-slate-400">{{ t('alarm.time') }}</label>
          <input
            id="alarm-time"
            v-model="form.time"
            type="time"
            class="mt-1 w-full rounded border border-slate-700 bg-slate-900 px-3 py-1.5 text-sm text-slate-100 focus:border-emerald-500 focus:outline-none"
          >
        </div>
      </div>

      <div class="mt-3">
        <span class="block text-xs text-slate-400">{{ t('alarm.days') }}</span>
        <div class="mt-1 flex flex-wrap gap-1.5">
          <button
            v-for="day in WEEK_DAYS"
            :key="day"
            type="button"
            class="h-8 w-8 rounded-full border text-xs transition"
            :class="
              form.days.includes(day)
                ? 'border-emerald-500 bg-emerald-500/20 text-emerald-300'
                : 'border-slate-700 bg-slate-900 text-slate-400 hover:border-slate-500'
            "
            :aria-label="DAY_NAMES[day]"
            :aria-pressed="form.days.includes(day)"
            @click="toggleDay(day)"
          >
            {{ DAY_LABELS[day] }}
          </button>
        </div>
        <p class="mt-1 text-xs text-slate-500">{{ t('alarm.daysHint') }}</p>
      </div>

      <div class="mt-3 grid grid-cols-1 gap-3 sm:grid-cols-2">
        <div>
          <label for="alarm-station" class="block text-xs text-slate-400">{{ t('alarm.station') }}</label>
          <select
            id="alarm-station"
            v-model="form.station"
            class="mt-1 w-full rounded border border-slate-700 bg-slate-900 px-3 py-1.5 text-sm text-slate-100 focus:border-emerald-500 focus:outline-none"
          >
            <option v-for="option in stationOptions" :key="option.value" :value="option.value">
              {{ option.label }} ({{ option.group }})
            </option>
          </select>
        </div>
        <div>
          <label for="alarm-volume" class="block text-xs text-slate-400">
            {{ t('alarm.volume') }} : {{ form.volume }}
          </label>
          <input
            id="alarm-volume"
            v-model.number="form.volume"
            type="range"
            min="0"
            max="100"
            class="mt-2 w-full accent-emerald-500"
          >
        </div>
      </div>

      <div class="mt-3 flex items-center justify-between gap-3">
        <button
          type="button"
          class="flex items-center gap-2 text-sm text-slate-300"
          :aria-pressed="form.fade"
          @click="form.fade = !form.fade"
        >
          <span
            class="relative h-5 w-9 shrink-0 rounded-full transition"
            :class="form.fade ? 'bg-emerald-600' : 'bg-slate-700'"
          >
            <span
              class="absolute top-0.5 h-4 w-4 rounded-full bg-white transition-all"
              :class="form.fade ? 'left-4' : 'left-0.5'"
            ></span>
          </span>
          {{ t('alarm.fade') }}
        </button>
        <div class="flex gap-2">
          <button
            type="button"
            class="rounded border border-slate-700 px-3 py-1.5 text-sm text-slate-300 transition hover:border-slate-500"
            @click="form = null"
          >
            {{ t('common.cancel') }}
          </button>
          <button
            type="button"
            class="rounded bg-emerald-600 px-3 py-1.5 text-sm font-medium text-white transition hover:bg-emerald-500 disabled:opacity-50"
            :disabled="pending || !form.station"
            @click="saveForm"
          >
            {{ t('common.save') }}
          </button>
        </div>
      </div>
    </div>

    <!-- Liste des réveils -->
    <div v-if="data && data.alarms.length > 0" class="space-y-2">
      <div
        v-for="alarm in data.alarms"
        :key="alarm.id"
        class="flex flex-wrap items-center gap-3 rounded-lg border border-slate-800 bg-slate-900/50 p-4"
        :class="{ 'opacity-60': !alarm.enabled }"
      >
        <div class="min-w-0">
          <p class="text-2xl font-semibold tabular-nums">{{ alarmTime(alarm) }}</p>
          <p class="mt-0.5 text-sm text-slate-400">
            {{ daysLabel(alarm) }}
            <template v-if="alarm.label"> · {{ alarm.label }}</template>
          </p>
          <p class="mt-0.5 text-xs text-slate-500">
            {{ alarm.station_name }} · {{ t('alarm.volumeAt', { volume: alarm.volume }) }}
            <template v-if="nextTrigger(alarm)"> · {{ t('alarm.next') }} {{ nextTrigger(alarm) }}</template>
          </p>
        </div>
        <div class="ml-auto flex flex-wrap items-center gap-2">
          <button
            type="button"
            class="rounded border border-slate-700 px-2.5 py-1 text-xs text-slate-300 transition hover:border-slate-500 disabled:opacity-50"
            :disabled="pending"
            @click="tryAlarm(alarm)"
          >
            {{ t('alarm.test') }}
          </button>
          <button
            type="button"
            class="rounded border border-slate-700 px-2.5 py-1 text-xs text-slate-300 transition hover:border-slate-500"
            @click="editForm(alarm)"
          >
            {{ t('common.edit') }}
          </button>
          <button
            type="button"
            class="rounded border border-slate-700 px-2.5 py-1 text-xs text-slate-300 transition hover:border-red-400 hover:text-red-400 disabled:opacity-50"
            :disabled="pending"
            @click="removeAlarm(alarm)"
          >
            {{ t('common.delete') }}
          </button>
        </div>
      </div>
    </div>
    <p v-else-if="data" class="text-sm text-slate-500">{{ t('alarm.empty') }}</p>

    <!-- Sleep timer -->
    <div class="rounded-lg border border-slate-800 bg-slate-900/50 p-4">
      <h3 class="text-sm font-medium text-slate-300">{{ t('alarm.sleepTitle') }}</h3>
      <p class="mt-1 text-xs text-slate-500">{{ t('alarm.sleepHint') }}</p>

      <div v-if="data?.sleep" class="mt-3 flex flex-wrap items-center justify-between gap-3 rounded border border-emerald-500/40 bg-emerald-500/10 p-3">
        <p class="text-sm text-emerald-300">
          {{ t('alarm.sleepActive') }} · <span class="font-semibold tabular-nums">{{ sleepCountdown }}</span>
        </p>
        <button
          type="button"
          class="rounded border border-slate-600 px-3 py-1.5 text-sm text-slate-200 transition hover:border-slate-400 disabled:opacity-50"
          :disabled="pending"
          @click="stopSleep"
        >
          {{ t('alarm.sleepCancel') }}
        </button>
      </div>

      <div v-else class="mt-3 flex flex-wrap items-center gap-2">
        <button
          v-for="preset in SLEEP_PRESETS"
          :key="preset"
          type="button"
          class="rounded border border-slate-700 px-3 py-1.5 text-sm text-slate-300 transition hover:border-emerald-500 hover:text-emerald-400 disabled:opacity-50"
          :disabled="pending"
          @click="startSleep(preset)"
        >
          {{ preset }} min
        </button>
        <div class="ml-auto flex items-center gap-2">
          <input
            v-model.number="sleepMinutes"
            type="number"
            min="1"
            max="1440"
            class="w-20 rounded border border-slate-700 bg-slate-900 px-2 py-1.5 text-sm text-slate-100 focus:border-emerald-500 focus:outline-none"
            :aria-label="t('alarm.sleepCustom')"
          >
          <button
            type="button"
            class="rounded bg-emerald-600 px-3 py-1.5 text-sm font-medium text-white transition hover:bg-emerald-500 disabled:opacity-50"
            :disabled="pending || sleepMinutes < 1 || sleepMinutes > 1440"
            @click="startSleep(sleepMinutes)"
          >
            {{ t('alarm.sleepStart') }}
          </button>
        </div>
      </div>
    </div>
  </section>
</template>
