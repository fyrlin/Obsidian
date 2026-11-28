// SPDX-License-Identifier: Apache-2.0

import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { render } from '@testing-library/react'
import { createMemoryRouter, RouterProvider } from 'react-router'

import { LiveProvider } from '@/components/live-provider'
import type { LiveStore } from '@/lib/live-store'
import { routes } from '@/routes'

/** Renders the whole app at `path`, with the given live store. */
export function renderApp(path: string, store: LiveStore) {
  const queryClient = new QueryClient({ defaultOptions: { queries: { retry: false } } })
  const router = createMemoryRouter(routes, { initialEntries: [path] })
  const result = render(
    <QueryClientProvider client={queryClient}>
      <LiveProvider store={store}>
        <RouterProvider router={router} />
      </LiveProvider>
    </QueryClientProvider>,
  )
  return { ...result, router }
}
