// SPDX-License-Identifier: Apache-2.0

/** Response of `GET /api/health`. */
export interface Health {
  status: 'ok'
  version: string
}

/** Thrown for any non-2xx API response, so callers can tell it from a network error. */
export class ApiError extends Error {
  readonly status: number

  constructor(status: number, message: string) {
    super(message)
    this.name = 'ApiError'
    this.status = status
  }
}

/** Fetches JSON from the backend. All API calls go through here. */
export async function getJson<T>(path: string, signal?: AbortSignal): Promise<T> {
  const response = await fetch(path, { signal, headers: { Accept: 'application/json' } })
  if (!response.ok) {
    throw new ApiError(response.status, `${path} returned ${response.status}`)
  }
  return (await response.json()) as T
}

export const fetchHealth = (signal?: AbortSignal) => getJson<Health>('/api/health', signal)
