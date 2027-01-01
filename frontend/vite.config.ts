/// <reference types="vitest/config" />
import { defineConfig } from 'vite';
import react from '@vitejs/plugin-react';
import tailwindcss from '@tailwindcss/vite';
import { VitePWA } from 'vite-plugin-pwa';
import path from 'path';

// The path on the shared host. The proxy there removes it before asking for a file.
const BASE = '/skyjo';

const apiProxy = {
  [`${BASE}/api`]: {
    target: 'http://localhost:3001',
    changeOrigin: true,
    ws: true,
    rewrite: (path: string) => path.slice(BASE.length),
  },
};

export default defineConfig({
  base: `${BASE}/`,
  plugins: [
    react(),
    tailwindcss(),
    VitePWA({
      registerType: 'prompt',
      includeAssets: ['favicon.ico', 'favicon.svg', 'apple-touch-icon.png', 'og-image.png'],
      manifest: {
        name: 'Skyjo',
        short_name: 'Skyjo',
        description:
          'Play Skyjo, run AI simulations, and analyze strategies — all in your browser.',
        id: `${BASE}/`,
        start_url: `${BASE}/`,
        scope: `${BASE}/`,
        display: 'standalone',
        theme_color: '#0b6462',
        background_color: '#e6eeed',
        icons: [
          {
            src: `${BASE}/favicon-192.png`,
            sizes: '192x192',
            type: 'image/png',
          },
          {
            src: `${BASE}/favicon-512.png`,
            sizes: '512x512',
            type: 'image/png',
          },
          {
            src: `${BASE}/favicon-512.png`,
            sizes: '512x512',
            type: 'image/png',
            purpose: 'maskable',
          },
          {
            src: `${BASE}/favicon.svg`,
            sizes: 'any',
            type: 'image/svg+xml',
          },
        ],
      },
      workbox: {
        globPatterns: ['**/*.{js,css,html,wasm,png,jpg,svg,ico,woff2}'],
        // Every game on the shared host sees the same caches, so ours need a name.
        cacheId: 'skyjo',
        navigateFallback: `${BASE}/index.html`,
        // Links to parties, shared replays and shared scorecards come from outside the app, so they always load the current deploy.
        navigateFallbackDenylist: [/^\/skyjo\/api\//, /^\/skyjo\/party\//, /^\/skyjo\/shared\//, /^\/skyjo\/scorecard\/shared/],
        maximumFileSizeToCacheInBytes: 10 * 1024 * 1024, // 10 MB for WASM
      },
    }),
  ],
  resolve: {
    alias: {
      '@': path.resolve(import.meta.dirname, './src'),
    },
  },
  server: { proxy: apiProxy },
  preview: { proxy: apiProxy },
  build: {
    target: 'esnext',
  },
  test: {
    globals: true,
    environment: 'jsdom',
    // Vitest serves from the root, whatever `base` says.
    env: { BASE_URL: `${BASE}/` },
    setupFiles: ['./src/setup-tests.ts'],
    include: ['src/**/*.test.{ts,tsx}'],
    css: false,
  },
});
