<script setup lang="ts">
import { computed } from 'vue'
import { useRouter } from 'vue-router'

import { SOURCE_LABELS, SOURCE_ORDER, type SourceKind } from '@/api/client'
import { useSourcesStore } from '@/stores/sources'

const store = useSourcesStore()
const router = useRouter()

const statusesByKind = computed(() => {
  const map = new Map<SourceKind, { available: boolean; detail: string | null }>()
  for (const status of store.statuses) {
    map.set(status.kind, { available: status.available, detail: status.detail })
  }
  return map
})

const volume = computed({
  get: () => store.config?.volume ?? 50,
  set: (value: number) => void store.setVolume(value),
})

function selectSource(kind: SourceKind) {
  void store.setActiveSource(kind)
  if (kind === 'dab') void router.push('/dab')
}
</script>

<template>
  <div v-if="store.error" class="mb-4 rounded border border-red-500/50 bg-red-500/10 p-3 text-sm text-red-300">
    {{ store.error }}
  </div>

  <section aria-label="Sources audio">
    <div class="grid grid-cols-1 gap-4 sm:grid-cols-2">
      <button
        v-for="kind in SOURCE_ORDER"
        :key="kind"
        type="button"
        class="rounded-lg border p-4 text-left transition"
        :class="
          store.activeSource === kind
            ? 'border-emerald-500 bg-emerald-500/10'
            : 'border-slate-800 bg-slate-900 hover:border-slate-600'
        "
        @click="selectSource(kind)"
      >
        <div class="flex items-center justify-between">
          <span class="text-base font-medium">{{ SOURCE_LABELS[kind] }}</span>
          <span
            class="rounded-full px-2 py-0.5 text-xs"
            :class="statusesByKind.get(kind)?.available ? 'bg-emerald-500/20 text-emerald-300' : 'bg-slate-700/50 text-slate-400'"
          >
            {{ statusesByKind.get(kind)?.available ? 'Disponible' : 'Indisponible' }}
          </span>
        </div>
        <p
          v-if="statusesByKind.get(kind)?.detail"
          class="mt-2 text-sm text-slate-400"
        >
          {{ statusesByKind.get(kind)?.detail }}
        </p>
      </button>
    </div>
  </section>

  <section
    aria-label="Volume"
    class="mt-6"
  >
    <label
      for="volume"
      class="text-sm text-slate-400"
    >Volume global</label>
    <div class="mt-2 flex items-center gap-3">
      <input
        id="volume"
        v-model.number="volume"
        type="range"
        min="0"
        max="100"
        class="w-full accent-emerald-500"
      >
      <span class="w-10 text-right text-sm tabular-nums">{{ volume }} %</span>
    </div>
  </section>
</template>
