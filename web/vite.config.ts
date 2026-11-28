// SPDX-License-Identifier: Apache-2.0
import path from 'node:path'
import tailwindcss from '@tailwindcss/vite'
import react from '@vitejs/plugin-react'
import { defineConfig } from 'vitest/config'

const BACKEND = 'http://127.0.0.1:7878'

// https://vite.dev/config/
export default defineConfig({
  plugins: [react(), tailwindcss()],
  resolve: {
    alias: { '@': path.resolve(import.meta.dirname, './src') },
  },
  server: {
    // During development the backend runs separately (`cargo run -p obsidian -- run`).
    // Forward API and WebSocket traffic to it so the browser sees one origin.
    proxy: {
      '/api': {
        target: BACKEND,
        ws: true,
        // The backend only answers requests addressed to itself (Host and Origin checks),
        // so present proxied requests as coming from the backend's own origin.
        changeOrigin: true,
        configure: (proxy) => {
          const sameOrigin = (request: { getHeader(name: string): unknown; setHeader(name: string, value: string): void }) => {
            if (request.getHeader('origin')) request.setHeader('origin', BACKEND)
          }
          proxy.on('proxyReq', sameOrigin)
          proxy.on('proxyReqWs', sameOrigin)
        },
      },
    },
  },
  build: {
    // Never inline assets as data: URLs. The Content Security Policy only
    // allows files served by Obsidian itself.
    assetsInlineLimit: 0,
  },
  test: {
    environment: 'jsdom',
  },
})
