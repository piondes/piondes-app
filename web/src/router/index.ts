import { createRouter, createWebHistory } from 'vue-router'
import HomeView from '../views/HomeView.vue'

const router = createRouter({
  history: createWebHistory(import.meta.env.BASE_URL),
  // Un hash (#update du bandeau de mise à jour) fait défiler jusqu'à
  // l'élément — le décalage laisse le bandeau du header visible ;
  // sans hash, retour en haut de page.
  scrollBehavior(to) {
    if (to.hash) return { el: to.hash, top: 60 }
    return { top: 0 }
  },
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
      path: '/fm',
      name: 'fm',
      component: () => import('../views/FmView.vue'),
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
      path: '/podcasts',
      name: 'podcasts',
      component: () => import('../views/PodcastView.vue'),
    },
    {
      path: '/bluetooth',
      name: 'bluetooth',
      component: () => import('../views/BluetoothView.vue'),
    },
    {
      path: '/airplay',
      name: 'airplay',
      // chargé paresseux comme les autres vues sources
      component: () => import('@/views/AirPlayView.vue'),
    },
    {
      path: '/multiroom',
      name: 'multiroom',
      component: () => import('../views/MultiroomView.vue'),
    },
    {
      path: '/cast',
      name: 'cast',
      // chargé paresseux comme les autres vues source
      component: () => import('@/views/CastView.vue'),
    },
    {
      path: '/upnp',
      name: 'upnp',
      component: () => import('@/views/UpnpView.vue'),
    },
    {
      path: '/alarms',
      name: 'alarms',
      component: () => import('../views/AlarmView.vue'),
    },
    {
      path: '/dsp',
      name: 'dsp',
      component: () => import('../views/DspView.vue'),
    },
    {
      path: '/settings',
      name: 'settings',
      component: () => import('../views/SettingsView.vue'),
    },
  ],
})

export default router
