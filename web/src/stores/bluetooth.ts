import { ref } from 'vue'
import { defineStore } from 'pinia'

import {
  bluetoothDisconnect,
  bluetoothForgetDevice,
  bluetoothSetTrust,
  fetchBluetoothStatus,
  updateBluetoothSettings,
  type BluetoothStatus,
} from '@/api/client'

export const useBluetoothStore = defineStore('bluetooth', () => {
  const status = ref<BluetoothStatus | null>(null)
  const loading = ref(false)
  const error = ref<string | null>(null)

  async function loadStatus() {
    try {
      status.value = await fetchBluetoothStatus()
    } catch (err) {
      error.value = err instanceof Error ? err.message : String(err)
    }
  }

  async function updateSettings(patch: {
    name?: string
    discoverable?: boolean
    pairable?: boolean
  }) {
    if (patch.name !== undefined && !patch.name.trim()) return
    loading.value = true
    error.value = null
    try {
      status.value = await updateBluetoothSettings(patch)
    } catch (err) {
      error.value = err instanceof Error ? err.message : String(err)
    } finally {
      loading.value = false
    }
  }

  async function disconnect(address: string) {
    loading.value = true
    error.value = null
    try {
      status.value = await bluetoothDisconnect(address)
    } catch (err) {
      error.value = err instanceof Error ? err.message : String(err)
    } finally {
      loading.value = false
    }
  }

  async function setTrust(address: string, trusted: boolean) {
    error.value = null
    try {
      status.value = await bluetoothSetTrust(address, trusted)
    } catch (err) {
      error.value = err instanceof Error ? err.message : String(err)
    }
  }

  async function forget(address: string) {
    loading.value = true
    error.value = null
    try {
      status.value = await bluetoothForgetDevice(address)
    } catch (err) {
      error.value = err instanceof Error ? err.message : String(err)
    } finally {
      loading.value = false
    }
  }

  return {
    status,
    loading,
    error,
    loadStatus,
    updateSettings,
    disconnect,
    setTrust,
    forget,
  }
})
