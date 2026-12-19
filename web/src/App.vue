<script setup lang="ts">
import { onMounted, onUnmounted } from 'vue'
import { RouterView } from 'vue-router'

import { connectRealtime } from '@/composables/useEvents'
import { useSourcesStore } from '@/stores/sources'

const store = useSourcesStore()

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
      <div class="mx-auto flex max-w-3xl items-center justify-between p-4">
        <h1 class="text-lg font-semibold tracking-wide">RaspberryAudioDAB</h1>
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
    </header>
    <main class="mx-auto max-w-3xl p-4">
      <RouterView />
    </main>
  </div>
</template>
