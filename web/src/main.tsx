// SPDX-License-Identifier: Apache-2.0

import { QueryCache, QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { StrictMode } from 'react'
import { createRoot } from 'react-dom/client'
import { createBrowserRouter, RouterProvider } from 'react-router'

import { AuthGate } from './components/auth-gate'
import { SourceProvider } from './components/source-provider'
import './index.css'
import { ApiError } from './lib/api'
import { SESSION_QUERY } from './lib/session-query'
import { routes } from './routes'

const queryClient: QueryClient = new QueryClient({
  queryCache: new QueryCache({
    // Signed out (session revoked or expired)? Re-check, which shows the sign-in screen.
    onError: (error, query) => {
      if (error instanceof ApiError && error.status === 401 && query.queryKey[0] !== SESSION_QUERY[0]) {
        void queryClient.invalidateQueries({ queryKey: SESSION_QUERY })
      }
    },
  }),
})
const router = createBrowserRouter(routes)

createRoot(document.getElementById('root')!).render(
  <StrictMode>
    <QueryClientProvider client={queryClient}>
      <AuthGate>
        <SourceProvider>
          <RouterProvider router={router} />
        </SourceProvider>
      </AuthGate>
    </QueryClientProvider>
  </StrictMode>,
)
