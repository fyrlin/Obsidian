// SPDX-License-Identifier: Apache-2.0

import { act, cleanup, fireEvent, screen, waitFor } from '@testing-library/react'
import { afterEach, describe, expect, it, vi } from 'vitest'

import { setDataSource } from '@/lib/api'
import { stubFetch } from '@/test/fetch'
import { fakeLive } from '@/test/live'
import { renderApp } from '@/test/render'

afterEach(() => {
  cleanup()
  vi.unstubAllGlobals()
  setDataSource('main')
})

const status = { version: '0', mode: 'live', detail: null, probes: [], eventsTotal: 0, running: 0, dropped: null, history: { enabled: true, note: null }, openedFile: null }

describe('Opening a replay file', () => {
  it('uploads the file, switches the app to it, and goes back to live', async () => {
    // jsdom can't open real WebSockets: record where the file session connects instead.
    const sockets: string[] = []
    vi.stubGlobal(
      'WebSocket',
      class {
        constructor(url: string) {
          sockets.push(url)
        }
        close() {}
      },
    )
    const fetch = stubFetch({
      '/api/status': () => status,
      '/api/replay/file': () => ({}),
    })
    const live = fakeLive()
    renderApp('/processes', live.store)
    await act(async () => live.socket().send({ type: 'hello', seq: 0 }))

    const file = new File(['{"type":"header"}\n'], 'attack.jsonl', { type: 'application/x-ndjson' })
    fireEvent.change(screen.getByLabelText('Replay file'), { target: { files: [file] } })

    expect(await screen.findByText(/Viewing replay file/)).toBeDefined()
    const upload = fetch.mock.calls.find(([url, init]) => url === '/api/replay/file' && init?.method === 'POST')!
    const headers = upload[1]!.headers as Record<string, string>
    expect(headers['Content-Type']).toBe('application/x-ndjson')
    expect(headers['X-File-Name']).toBe('attack.jsonl')
    // The live connection now asks for the file's data.
    await waitFor(() => expect(sockets.at(-1)).toMatch(/\/api\/live\?source=file$/))

    fireEvent.click(screen.getByRole('button', { name: 'Back to live' }))
    await waitFor(() => expect(screen.queryByText(/Viewing replay file/)).toBeNull())
    expect(fetch.mock.calls.some(([url, init]) => url === '/api/replay/file' && init?.method === 'DELETE')).toBe(true)
  })

  it('explains why a file was refused', async () => {
    vi.stubGlobal('WebSocket', class { close() {} })
    const fetch = vi.fn(async (url: string) =>
      url === '/api/replay/file'
        ? new Response('{"error":"not a valid replay file: line 1: invalid header"}', { status: 400 })
        : new Response(JSON.stringify(status)),
    )
    vi.stubGlobal('fetch', fetch)
    const live = fakeLive()
    renderApp('/', live.store)
    await act(async () => live.socket().send({ type: 'hello', seq: 0 }))

    const file = new File(['nonsense'], 'notes.txt')
    fireEvent.change(screen.getByLabelText('Replay file'), { target: { files: [file] } })
    expect((await screen.findByRole('alert')).textContent).toContain('invalid header')
    expect(screen.queryByText(/Viewing replay file/)).toBeNull()
  })
})
