<script setup lang="ts">
import { computed, onMounted, onUnmounted, ref } from 'vue'
import { useRoute, RouterLink, RouterView } from 'vue-router'
import { useI18n } from 'vue-i18n'

import { connectRealtime } from '@/composables/useEvents'
import { LOCALES, LOCALE_FLAGS, persistLocale, type Locale } from '@/i18n'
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

// Volume global : pendant le drag, la valeur affichée reste locale —
// une resynchronisation serveur ne doit pas faire « sauter » le curseur
// sous le doigt de l'utilisateur.
const draggingVolume = ref(false)
const draggedVolume = ref(50)
let volumeSendTimer: ReturnType<typeof setTimeout> | null = null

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

onMounted(async () => {
  await store.load()
  realtime = connectRealtime({
    onInit: (config, sources) => store.applySnapshot(config, sources),
    onEvent: scheduleResync,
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
    <header class="border-b border-slate-800">
      <div class="mx-auto flex max-w-3xl items-center justify-between gap-4 p-4">
        <div class="flex items-center gap-4">
          <RouterLink
            v-if="route.path !== '/'"
            to="/"
            class="text-sm text-slate-400 transition hover:text-slate-100"
            :aria-label="t('app.menu')"
          >
            {{ t('app.menu') }}
          </RouterLink>
          <h1 class="text-lg font-semibold tracking-wide">PiOndes</h1>
        </div>
        <div class="flex items-center gap-3">
          <select
            :value="locale"
            :aria-label="t('app.language')"
            class="rounded border border-slate-700 bg-slate-900 px-1.5 py-1 text-xs text-slate-300 focus:border-emerald-500 focus:outline-none"
            @change="switchLocale(($event.target as HTMLSelectElement).value)"
          >
            <option v-for="option in LOCALES" :key="option" :value="option">
              {{ LOCALE_FLAGS[option] }} {{ option.toUpperCase() }}
            </option>
          </select>
          <RouterLink
            v-if="route.path !== '/settings'"
            to="/settings"
            class="text-sm text-slate-400 transition hover:text-slate-100"
            :aria-label="t('app.settings')"
          >
            {{ t('app.settings') }}
          </RouterLink>
          <div
            v-if="store.config"
            class="flex w-44 items-center gap-1"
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
              class="w-full accent-emerald-500"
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
          <span
            v-if="store.loading"
            class="text-sm text-slate-400"
          >{{ t('common.loading') }}</span>
          <span
            v-else-if="store.error"
            class="text-sm text-red-400"
            :title="store.error"
          >{{ t('common.offline') }}</span>
          <span
            v-else
            class="text-sm text-emerald-400"
          >{{ t('common.online') }}</span>
        </div>
      </div>
    </header>
    <main class="mx-auto max-w-3xl p-4">
      <RouterView />
    </main>
  </div>
</template>
