// SPDX-License-Identifier: Apache-2.0
import path from 'node:path'
import tailwindcss from '@tailwindcss/vite'
import react from '@vitejs/plugin-react'
import { defineConfig } from 'vitest/config'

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
      '/api': { target: 'http://127.0.0.1:7878', ws: true },
    },
  },
  test: {
    environment: 'jsdom',
  },
})
