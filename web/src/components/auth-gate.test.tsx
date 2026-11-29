// SPDX-License-Identifier: Apache-2.0

import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { cleanup, render, screen, waitFor } from '@testing-library/react'
import { afterEach, describe, expect, it, vi } from 'vitest'

import { AuthGate } from '@/components/auth-gate'

afterEach(() => {
  cleanup()
  vi.unstubAllGlobals()
  window.history.replaceState(null, '', '/')
})

function renderGate() {
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } })
  return render(
    <QueryClientProvider client={client}>
      <AuthGate>
        <p>the app</p>
      </AuthGate>
    </QueryClientProvider>,
  )
}

const respond = (status: number, body: unknown = {}) => new Response(status === 204 ? null : JSON.stringify(body), { status })

describe('AuthGate', () => {
  it('shows the app to a signed-in browser', async () => {
    vi.stubGlobal('fetch', vi.fn(async () => respond(200, { id: 'a', current: true })))
    renderGate()
    expect(await screen.findByText('the app')).toBeDefined()
  })

  it('explains how to sign in otherwise', async () => {
    vi.stubGlobal('fetch', vi.fn(async () => respond(401, { error: 'sign in first' })))
    renderGate()
    expect(await screen.findByRole('heading', { name: 'Sign in to Obsidian' })).toBeDefined()
    expect(screen.getByText('sudo obsidian login')).toBeDefined()
    expect(screen.queryByText('the app')).toBeNull()
  })

  it('redeems the code from the link once and hides it', async () => {
    window.history.replaceState(null, '', '/login#code=abc123')
    const replace = vi.fn()
    vi.stubGlobal('location', { ...window.location, pathname: '/login', hash: '#code=abc123', replace })
    const fetch = vi.fn(async () => respond(204))
    vi.stubGlobal('fetch', fetch)
    renderGate()
    await waitFor(() => expect(replace).toHaveBeenCalledWith('/'))
    expect(fetch).toHaveBeenCalledTimes(1)
    const [url, init] = fetch.mock.calls[0] as unknown as [string, RequestInit]
    expect(url).toBe('/api/auth/login')
    expect(JSON.parse(String(init.body))).toEqual({ code: 'abc123' })
    // The code is gone from the address bar.
    expect(window.history.state).toBeNull()
  })

  it('says when a link is used up', async () => {
    vi.stubGlobal('location', { ...window.location, pathname: '/login', hash: '#code=old', replace: vi.fn() })
    vi.stubGlobal('fetch', vi.fn(async () => respond(401, { error: 'this login link is invalid, already used or expired' })))
    renderGate()
    expect(await screen.findByText(/already used or expired/)).toBeDefined()
  })
})
