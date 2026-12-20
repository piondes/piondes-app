import { fileURLToPath, URL } from 'node:url'

import { defineConfig } from 'vite'
import vue from '@vitejs/plugin-vue'
import tailwindcss from '@tailwindcss/vite'
import { VitePWA } from 'vite-plugin-pwa'

// https://vite.dev/config/
export default defineConfig({
  plugins: [
    vue(),
    tailwindcss(),
    VitePWA({
      // Le service worker se met à jour dès qu'une nouvelle version est
      // publiée : l'utilisateur voit une notification de mise à jour
      // ou recharge simplement.
      registerType: 'autoUpdate',
      includeAssets: ['favicon.ico', 'apple-touch-icon.png'],
      manifest: {
        name: 'PiOndes',
        short_name: 'PiOndes',
        description:
          'Plateforme audio multi-sources sur Raspberry Pi : DAB+, Spotify Connect, Bluetooth, radio internet, multiroom.',
        lang: 'fr',
        theme_color: '#10b981',
        background_color: '#020617',
        display: 'standalone',
        orientation: 'any',
        start_url: '/',
        icons: [
          {
            src: 'icons/pwa-192x192.png',
            sizes: '192x192',
            type: 'image/png',
          },
          {
            src: 'icons/pwa-512x512.png',
            sizes: '512x512',
            type: 'image/png',
          },
          {
            src: 'icons/maskable-192x192.png',
            sizes: '192x192',
            type: 'image/png',
            purpose: 'maskable',
          },
          {
            src: 'icons/maskable-512x512.png',
            sizes: '512x512',
            type: 'image/png',
            purpose: 'maskable',
          },
        ],
      },
      workbox: {
        // Shell SPA : toute navigation inconnue retombe sur index.html,
        // sauf l'API (REST + WebSocket) qui ne doit jamais être cachée.
        navigateFallback: '/',
        navigateFallbackDenylist: [/^\/api\//],
      },
    }),
  ],
  resolve: {
    alias: {
      '@': fileURLToPath(new URL('./src', import.meta.url)),
    },
  },
  server: {
    proxy: {
      // En dev, l'API du backend Rust est servie par le serveur Vite.
      '/api': 'http://localhost:8080',
    },
  },
})
