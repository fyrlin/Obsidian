// SPDX-License-Identifier: Apache-2.0

/** Response of `GET /api/health`. */
export interface Health {
  status: 'ok'
  version: string
}

/** How a process exited. Times are milliseconds since the Unix epoch. */
export interface ProcessExit {
  at: number
  code: number | null
  signal: number | null
}

/** One process, as the backend describes it. */
export interface Process {
  /** Unique record ID. PIDs get reused; these don't. */
  id: number
  pid: number
  ppid: number
  /** The record of the process that started this one. */
  parentId: number | null
  name: string
  exe: string | null
  args: string[]
  argsTruncated: boolean
  uid: number | null
  user: string | null
  gid: number | null
  kernelThread: boolean
  startedAt: number | null
  exit: ProcessExit | null
}

/** Response of `GET /api/processes`. */
export interface Snapshot {
  /** Sequence number of the last update included. */
  seq: number
  processes: Process[]
}

/** Response of `GET /api/processes/{id}`. */
export interface ProcessDetail {
  process: Process
  /** Oldest first. */
  ancestors: Process[]
  children: Process[]
}

export type SourceMode = 'live' | 'replay' | 'unavailable'

export interface Dropped {
  kernel: number
  pipeline: number
}

/** Response of `GET /api/status`. */
export interface Status {
  version: string
  mode: SourceMode
  /** Replay file name, or why live data is unavailable. */
  detail: string | null
  probes: { name: string; error: string | null }[]
  eventsTotal: number
  running: number
  dropped: Dropped | null
}

/** One numbered change from the live stream. */
export interface Update {
  seq: number
  /** Everything was replaced: reload. */
  reset?: boolean
  upsert?: Process[]
  remove?: number[]
}

/** Messages on the `/api/live` WebSocket. */
export type LiveMessage =
  | { type: 'hello'; seq: number }
  | { type: 'updates'; updates: Update[] }
  | { type: 'stats'; eventsTotal: number; running: number; dropped: Dropped | null }
  | { type: 'lagged' }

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
export const fetchStatus = (signal?: AbortSignal) => getJson<Status>('/api/status', signal)
export const fetchSnapshot = (signal?: AbortSignal) => getJson<Snapshot>('/api/processes', signal)
export const fetchProcess = (id: number, signal?: AbortSignal) =>
  getJson<ProcessDetail>(`/api/processes/${id}`, signal)

/** The WebSocket URL for the live stream, on the same host as the page. */
export function liveUrl(location: Location = window.location): string {
  const scheme = location.protocol === 'https:' ? 'wss:' : 'ws:'
  return `${scheme}//${location.host}/api/live`
}
