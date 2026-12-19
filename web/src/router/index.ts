import { createRouter, createWebHistory } from 'vue-router'
import HomeView from '../views/HomeView.vue'

const router = createRouter({
  history: createWebHistory(import.meta.env.BASE_URL),
  routes: [
    {
      path: '/',
      name: 'home',
      component: HomeView,
    },
    {
      path: '/dab',
      name: 'dab',
      component: () => import('../views/DabView.vue'),
    },
    {
      path: '/spotify',
      name: 'spotify',
      component: () => import('../views/SpotifyView.vue'),
    },
    {
      path: '/radio',
      name: 'radio',
      component: () => import('../views/RadioView.vue'),
    },
    {
      path: '/bluetooth',
      name: 'bluetooth',
      component: () => import('../views/BluetoothView.vue'),
    },
    {
      path: '/multiroom',
      name: 'multiroom',
      component: () => import('../views/MultiroomView.vue'),
    },
    {
      path: '/settings',
      name: 'settings',
      component: () => import('../views/SettingsView.vue'),
    },
  ],
})

export default router
