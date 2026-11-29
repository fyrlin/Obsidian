// SPDX-License-Identifier: Apache-2.0

import { act, cleanup, fireEvent, screen, waitFor, within } from '@testing-library/react'
import { afterEach, beforeAll, describe, expect, it, vi } from 'vitest'

import type { HistoryEvent, Status } from '@/lib/api'
import { stubFetch } from '@/test/fetch'
import { fakeLive } from '@/test/live'
import { renderApp } from '@/test/render'

beforeAll(() => {
  vi.spyOn(HTMLElement.prototype, 'clientWidth', 'get').mockReturnValue(600)
})

afterEach(() => {
  cleanup()
  vi.unstubAllGlobals()
})

const status = (enabled: boolean): Status => ({
  version: '0.0.0',
  mode: 'live',
  detail: null,
  probes: [],
  eventsTotal: 0,
  running: 0,
  dropped: null,
  history: { enabled, note: enabled ? null : 'permission denied' },
  openedFile: null,
})

const event = (id: number, fields: Partial<HistoryEvent>): HistoryEvent => ({
  id,
  time: 1_700_000_000_000 + id * 1000,
  kind: 'exec',
  pid: 100 + id,
  ppid: 1,
  uid: 33,
  user: 'www-data',
  name: 'sh',
  exe: '/usr/bin/sh',
  args: ['sh', '-c', 'id'],
  argsTruncated: false,
  exitCode: null,
  exitSignal: null,
  startedAt: null,
  kernelThread: false,
  ...fields,
})

async function openEvents(path: string, historyEnabled = true) {
  const fetch = stubFetch({
    '/api/status': () => status(historyEnabled),
    '/api/events': () => ({
      events: [
        event(2, { kind: 'exit', name: 'curl', args: null, exitCode: 6 }),
        event(1, { args: ['curl', '-s', 'https://files.example.net/x.sh'], name: 'curl' }),
      ],
      next: null,
    }),
    '/api/events/histogram': (url) => ({
      from: Number(url.searchParams.get('from')),
      to: Number(url.searchParams.get('to')),
      bucketMs: 30_000,
      buckets: [
        { start: 0, fork: 1, exec: 2, exit: 1 },
        { start: 30_000, fork: 0, exec: 1, exit: 0 },
      ],
    }),
  })
  const live = fakeLive()
  const app = renderApp(path, live.store)
  await act(async () => live.socket().send({ type: 'hello', seq: 0 }))
  return { fetch, ...app }
}

const requested = (fetch: ReturnType<typeof stubFetch>, path: string) =>
  fetch.mock.calls.map(([url]) => new URL(url, 'http://localhost')).filter((url) => url.pathname === path)

describe('EventsPage', () => {
  it('shows the timeline and the matching events', async () => {
    await openEvents('/events')
    const table = await screen.findByRole('table')
    const rows = within(table).getAllByRole('row').slice(1)
    expect(rows).toHaveLength(2)
    expect(rows[0].textContent).toContain('exit code 6')
    expect(rows[1].textContent).toContain('curl -s https://files.example.net/x.sh')
    // Legend totals come from the histogram.
    const timeline = screen.getByRole('region', { name: 'Event timeline' })
    expect(within(timeline).getByText('Programs started').parentElement?.textContent).toContain('3')
  })

  it('sends filters from the URL to the API', async () => {
    const { fetch } = await openEvents('/events?kind=exec,exit&user=www-data&q=curl&from=1000&to=5000')
    await screen.findByRole('table')
    const url = requested(fetch, '/api/events').at(-1)!
    expect(url.searchParams.get('kind')).toBe('exec,exit')
    expect(url.searchParams.get('user')).toBe('www-data')
    expect(url.searchParams.get('q')).toBe('curl')
    expect(url.searchParams.get('from')).toBe('1000')
    expect(url.searchParams.get('to')).toBe('5000')
    expect(screen.getByRole('button', { name: 'Zoom out' })).toBeDefined()
  })

  it('filters to a process when its PID is clicked', async () => {
    const { router } = await openEvents('/events')
    await screen.findByRole('table')
    fireEvent.click(screen.getByRole('button', { name: '101' }))
    await waitFor(() => expect(router.state.location.search).toContain('pid=101'))
  })

  it('offers exports with the same filters', async () => {
    await openEvents('/events?q=curl&from=1000&to=5000')
    await screen.findByRole('table')
    const csv = screen.getByRole('link', { name: 'CSV' }).getAttribute('href')!
    expect(csv).toContain('/api/events/export?')
    expect(csv).toContain('format=csv')
    expect(csv).toContain('q=curl')
    expect(screen.getByRole('link', { name: 'Replay file' }).getAttribute('href')).toContain('format=recording')
  })

  it('explains when history is off', async () => {
    await openEvents('/events', false)
    expect(await screen.findByText('History isn’t being saved.')).toBeDefined()
    expect(screen.getByText(/permission denied/)).toBeDefined()
  })
})
