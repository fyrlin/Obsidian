// SPDX-License-Identifier: Apache-2.0

import { act, cleanup, fireEvent, screen, waitFor, within } from '@testing-library/react'
import { afterEach, describe, expect, it, vi } from 'vitest'

import { stubFetch } from '@/test/fetch'
import { fakeLive } from '@/test/live'
import { renderApp } from '@/test/render'

afterEach(() => {
  cleanup()
  vi.unstubAllGlobals()
})

const firefox = 'Mozilla/5.0 (X11; Linux x86_64; rv:147.0) Gecko/20100101 Firefox/147.0'

describe('Settings and sign-ins', () => {
  it('lists signed-in browsers and signs one out', async () => {
    const fetch = stubFetch({
      '/api/status': () => ({ mode: 'live', history: { enabled: true, note: null }, openedFile: null }),
      '/api/auth/sessions': () => [
        { id: 'mine', created: 1, lastUsed: 2, userAgent: firefox, current: true },
        { id: 'other', created: 3, lastUsed: 4, userAgent: 'curl/8.23.0', current: false },
      ],
      '/api/auth/sessions/other': () => ({}),
    })
    const live = fakeLive()
    renderApp('/settings', live.store)
    await act(async () => live.socket().send({ type: 'hello', seq: 0 }))

    const list = await screen.findByRole('list')
    const rows = within(list).getAllByRole('listitem')
    expect(rows[0].textContent).toContain('Firefox 147 on Linux')
    expect(rows[0].textContent).toContain('This browser')
    // You can't sign yourself out from the list (that's the Sign out button).
    expect(within(rows[0]).queryByRole('button')).toBeNull()

    fireEvent.click(within(rows[1]).getByRole('button', { name: /Sign out curl/ }))
    await waitFor(() =>
      expect(fetch.mock.calls.some(([url, init]) => url === '/api/auth/sessions/other' && init?.method === 'DELETE')).toBe(true),
    )
  })

  it('warns when another browser signs in', async () => {
    stubFetch({ '/api/status': () => ({ mode: 'live', history: { enabled: true, note: null }, openedFile: null }) })
    const live = fakeLive()
    renderApp('/', live.store)
    await act(async () => live.socket().send({ type: 'hello', seq: 0 }))
    await act(async () => live.socket().send({ type: 'signIn', at: Date.now(), userAgent: firefox }))

    const alert = await screen.findByRole('alert')
    expect(alert.textContent).toContain('A new browser signed in')
    expect(alert.textContent).toContain('Firefox 147 on Linux')
    fireEvent.click(within(alert).getByRole('button', { name: 'Dismiss' }))
    expect(screen.queryByRole('alert')).toBeNull()
  })
})
