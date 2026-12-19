<script setup lang="ts">
import { computed, onMounted, onUnmounted } from 'vue'
import { useRoute, RouterLink, RouterView } from 'vue-router'

import { connectRealtime } from '@/composables/useEvents'
import { useSourcesStore } from '@/stores/sources'

const store = useSourcesStore()
const route = useRoute()

const volume = computed({
  get: () => store.config?.volume ?? 50,
  set: (value: number) => void store.setVolume(value),
})

let realtime: { close: () => void } | null = null

onMounted(async () => {
  await store.load()
  realtime = connectRealtime({
    onInit: (config, sources) => store.applySnapshot(config, sources),
    onEvent: () => {
      // Un événement serveur signifie que l'état a changé : on resynchronise.
      void store.load()
    },
  })
})

onUnmounted(() => {
  realtime?.close()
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
            aria-label="Retour au menu principal"
          >
            ← Menu
          </RouterLink>
          <h1 class="text-lg font-semibold tracking-wide">PiOndes</h1>
        </div>
        <div class="flex items-center gap-3">
          <RouterLink
            v-if="route.path !== '/settings'"
            to="/settings"
            class="text-sm text-slate-400 transition hover:text-slate-100"
            aria-label="Réglages des outils"
          >
            Réglages
          </RouterLink>
          <div
            v-if="store.config"
            class="flex w-44 items-center gap-2"
            aria-label="Volume global"
          >
            <label for="global-volume" class="text-xs text-slate-500">Vol.</label>
            <input
              id="global-volume"
              v-model.number="volume"
              type="range"
              min="0"
              max="100"
              class="w-full accent-emerald-500"
            >
            <span class="w-8 text-right text-xs tabular-nums text-slate-400">{{ volume }}</span>
          </div>
          <span
            v-if="store.loading"
            class="text-sm text-slate-400"
          >Chargement…</span>
          <span
            v-else-if="store.error"
            class="text-sm text-red-400"
            :title="store.error"
          >Hors ligne</span>
          <span
            v-else
            class="text-sm text-emerald-400"
          >En ligne</span>
        </div>
      </div>
    </header>
    <main class="mx-auto max-w-3xl p-4">
      <RouterView />
    </main>
  </div>
</template>
