// SPDX-License-Identifier: Apache-2.0

import { act, cleanup, screen } from '@testing-library/react'
import { afterEach, describe, expect, it, vi } from 'vitest'

import type { Status } from '@/lib/api'
import { fakeLive } from '@/test/live'
import { renderApp } from '@/test/render'

const status = (mode: Status['mode'], detail: string | null = null): Status => ({
  version: '1.2.3',
  mode,
  detail,
  probes: [],
  eventsTotal: 0,
  running: 0,
  dropped: null,
  history: { enabled: false, note: null },
  openedFile: null,
})

function stubStatus(body: Status) {
  vi.stubGlobal('fetch', vi.fn(async () => new Response(JSON.stringify(body))))
}

afterEach(() => {
  cleanup()
  vi.unstubAllGlobals()
})

describe('AppShell', () => {
  it('marks the current page in the sidebar', async () => {
    stubStatus(status('live'))
    renderApp('/network', fakeLive().store)

    const current = await screen.findByRole('link', { current: 'page' })
    expect(current.textContent).toContain('Network')
    expect(screen.getByRole('heading', { level: 1 }).textContent).toBe('Network')
  })

  it('shows Recording with the event rate once connected', async () => {
    stubStatus(status('live'))
    const live = fakeLive()
    renderApp('/', live.store)
    expect(screen.getByText('Connecting…')).toBeDefined()

    await act(async () => live.socket().send({ type: 'hello', seq: 0 }))
    expect(await screen.findByText('Recording')).toBeDefined()
  })

  it('shows Replay when playing back a recording', async () => {
    stubStatus(status('replay', 'demo.jsonl'))
    const live = fakeLive()
    renderApp('/', live.store)
    await act(async () => live.socket().send({ type: 'hello', seq: 0 }))
    expect(await screen.findByText('Replay')).toBeDefined()
  })

  it('shows a banner when the connection is lost', async () => {
    stubStatus(status('live'))
    const live = fakeLive()
    renderApp('/', live.store)
    await act(async () => live.socket().send({ type: 'hello', seq: 0 }))
    await screen.findByText('Recording')

    await act(async () => live.socket().close())
    expect(screen.getByText('Backend offline')).toBeDefined()
    expect(screen.getByRole('status').textContent).toContain('Reconnecting')
    live.store.stop()
  })
})
