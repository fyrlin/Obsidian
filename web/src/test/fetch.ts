// SPDX-License-Identifier: Apache-2.0

import { vi } from 'vitest'

/** A fake `fetch` that answers by path. Returns the mock, to inspect calls. */
export function stubFetch(routes: Record<string, (url: URL, init?: RequestInit) => unknown>) {
  const mock = vi.fn(async (input: string, init?: RequestInit) => {
    const url = new URL(input, 'http://localhost')
    const handler = routes[url.pathname]
    if (!handler) return new Response('{"error":"not found"}', { status: 404 })
    return new Response(JSON.stringify(handler(url, init)))
  })
  vi.stubGlobal('fetch', mock)
  return mock
}
