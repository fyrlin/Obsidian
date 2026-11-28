// SPDX-License-Identifier: Apache-2.0

import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { cleanup, render, screen } from '@testing-library/react'
import { createMemoryRouter, RouterProvider } from 'react-router'
import { afterEach, describe, expect, it, vi } from 'vitest'

import { routes } from '@/routes'

function renderAt(path: string) {
  const queryClient = new QueryClient({ defaultOptions: { queries: { retry: false } } })
  const router = createMemoryRouter(routes, { initialEntries: [path] })
  return render(
    <QueryClientProvider client={queryClient}>
      <RouterProvider router={router} />
    </QueryClientProvider>,
  )
}

afterEach(() => {
  cleanup()
  vi.unstubAllGlobals()
})

describe('AppShell', () => {
  it('marks the current page in the sidebar', async () => {
    vi.stubGlobal('fetch', vi.fn().mockRejectedValue(new Error('offline')))
    renderAt('/processes')

    const current = await screen.findByRole('link', { current: 'page' })
    expect(current.textContent).toContain('Processes')
    expect(screen.getByRole('heading', { level: 1 }).textContent).toBe('Processes')
  })

  it('shows when the backend is unreachable', async () => {
    vi.stubGlobal('fetch', vi.fn().mockRejectedValue(new Error('offline')))
    renderAt('/')

    expect(await screen.findByText('Backend offline')).toBeDefined()
  })

  it('shows the backend version when connected', async () => {
    vi.stubGlobal(
      'fetch',
      vi.fn().mockResolvedValue(new Response(JSON.stringify({ status: 'ok', version: '1.2.3' }))),
    )
    renderAt('/')

    expect(await screen.findByText('Connected')).toBeDefined()
    expect(screen.getByText('v1.2.3')).toBeDefined()
  })
})
