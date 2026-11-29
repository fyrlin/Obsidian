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
  history: HistoryStatus
  /** The replay file opened in the browser, if any. */
  openedFile: string | null
}

/** Whether history is being saved, and how much there is. */
export interface HistoryStatus {
  enabled: boolean
  /** Why history is off. */
  note: string | null
  events?: number
  /** Milliseconds since the Unix epoch. */
  oldest?: number | null
  newest?: number | null
  sizeBytes?: number
}

export type EventKind = 'fork' | 'exec' | 'exit'

/** One stored event. Times are milliseconds since the Unix epoch. */
export interface HistoryEvent {
  id: number
  time: number
  kind: EventKind
  pid: number
  ppid: number
  uid: number | null
  user: string | null
  name: string
  exe: string | null
  args: string[] | null
  argsTruncated: boolean
  exitCode: number | null
  exitSignal: number | null
  startedAt: number | null
  kernelThread: boolean
}

/** Response of `GET /api/events`. */
export interface EventsPage {
  events: HistoryEvent[]
  /** Pass as `before` for the next (older) page. */
  next: string | null
}

export interface HistogramBucket {
  start: number
  fork: number
  exec: number
  exit: number
}

/** Response of `GET /api/events/histogram`. */
export interface Histogram {
  from: number
  to: number
  bucketMs: number
  buckets: HistogramBucket[]
}

/** Filters shared by the history endpoints. */
export interface HistoryQuery {
  from?: number
  to?: number
  kinds?: EventKind[]
  pid?: number
  user?: string
  q?: string
}

/** Response of `GET /api/replay`. */
export interface ReplayState {
  file: string | null
  positionMs: number
  durationMs: number
  playing: boolean
  /** Speed factor, or null for "as fast as possible". */
  speed: number | null
  looping: boolean
}

export type ReplayCommand =
  | { action: 'play' }
  | { action: 'pause' }
  | { action: 'speed'; value: number | 'max' }
  | { action: 'loop'; value: boolean }
  | { action: 'seek'; positionMs: number }

/** A signed-in browser. Times are milliseconds since the Unix epoch. */
export interface SessionInfo {
  id: string
  created: number
  lastUsed: number
  userAgent: string | null
  /** Whether it's this browser. */
  current: boolean
}

/** Another browser signed in. */
export interface SignInNotice {
  at: number
  userAgent: string | null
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
  | ({ type: 'signIn' } & SignInNotice)

/** Thrown for any non-2xx API response, so callers can tell it from a network error. */
export class ApiError extends Error {
  readonly status: number

  constructor(status: number, message: string) {
    super(message)
    this.name = 'ApiError'
    this.status = status
  }
}

/**
 * Which data the app shows: the main session (your machine, or a replay
 * started from the command line), or a replay file opened in the browser.
 */
export type DataSource = 'main' | 'file'

let dataSource: DataSource = 'main'

/** Switches every API call to another data source. */
export function setDataSource(source: DataSource): void {
  dataSource = source
}

/** Adds `source=file` to an API path when showing an opened file. */
export function withSource(path: string): string {
  if (dataSource === 'main') return path
  return `${path}${path.includes('?') ? '&' : '?'}source=file`
}

/** Fetches JSON from the backend. All API calls go through here. */
export async function getJson<T>(path: string, signal?: AbortSignal): Promise<T> {
  const response = await fetch(withSource(path), { signal, headers: { Accept: 'application/json' } })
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

/** Query string for the history endpoints. */
export function historyParams(query: HistoryQuery, extra: Record<string, string | number | undefined> = {}): string {
  const params = new URLSearchParams()
  const add = (key: string, value: string | number | undefined) => {
    if (value !== undefined && value !== '') params.set(key, String(value))
  }
  add('from', query.from)
  add('to', query.to)
  add('kind', query.kinds?.join(','))
  add('pid', query.pid)
  add('user', query.user)
  add('q', query.q?.trim())
  for (const [key, value] of Object.entries(extra)) add(key, value)
  return params.toString()
}

export const fetchEvents = (query: HistoryQuery, before?: string, signal?: AbortSignal) =>
  getJson<EventsPage>(`/api/events?${historyParams(query, { before, limit: 200 })}`, signal)

export const fetchHistogram = (query: HistoryQuery, buckets: number, signal?: AbortSignal) =>
  getJson<Histogram>(`/api/events/histogram?${historyParams(query, { buckets })}`, signal)

/** The download link for an export. */
export const exportUrl = (query: HistoryQuery, format: 'json' | 'csv' | 'recording') =>
  withSource(`/api/events/export?${historyParams(query, { format })}`)

export const fetchReplay = (signal?: AbortSignal) => getJson<ReplayState>('/api/replay', signal)

/** Sends a replay command; returns the new state. */
export async function sendReplay(command: ReplayCommand): Promise<ReplayState> {
  const response = await fetch(withSource('/api/replay'), {
    method: 'POST',
    headers: { 'Content-Type': 'application/json', Accept: 'application/json' },
    body: JSON.stringify(command),
  })
  if (!response.ok) throw new ApiError(response.status, `replay command failed (${response.status})`)
  return (await response.json()) as ReplayState
}

/** Sends JSON and checks the answer. Returns nothing (204) or parsed JSON. */
async function send(method: string, path: string, body?: unknown): Promise<void> {
  const response = await fetch(path, {
    method,
    headers: body === undefined ? {} : { 'Content-Type': 'application/json' },
    body: body === undefined ? undefined : JSON.stringify(body),
  })
  if (!response.ok) {
    const json = (await response.json().catch(() => null)) as { error?: string } | null
    throw new ApiError(response.status, json?.error ?? `${path} returned ${response.status}`)
  }
}

/** The current session; throws `ApiError` 401 when signed out. */
export const fetchSession = (signal?: AbortSignal) => getJson<SessionInfo>('/api/auth/session', signal)
export const fetchSessions = (signal?: AbortSignal) => getJson<SessionInfo[]>('/api/auth/sessions', signal)
/** Trades a one-time login code for a session cookie. */
export const signIn = (code: string) => send('POST', '/api/auth/login', { code })
export const signOut = () => send('POST', '/api/auth/logout')
export const revokeSession = (id: string) => send('DELETE', `/api/auth/sessions/${encodeURIComponent(id)}`)
export const revokeAllSessions = () => send('DELETE', '/api/auth/sessions')

/** Opens a replay file next to the main session. Throws with the server's explanation if it's refused. */
export async function openReplayFile(file: File): Promise<void> {
  const response = await fetch('/api/replay/file', {
    method: 'POST',
    headers: {
      'Content-Type': 'application/x-ndjson',
      // Only printable ASCII is allowed in headers.
      'X-File-Name': file.name.replace(/[^\x20-\x7e]/g, '_'),
    },
    body: file,
  })
  if (!response.ok) {
    const body = (await response.json().catch(() => null)) as { error?: string } | null
    throw new ApiError(response.status, body?.error ?? `couldn't open the file (${response.status})`)
  }
}

/** Closes the opened replay file. */
export async function closeReplayFile(): Promise<void> {
  await fetch('/api/replay/file', { method: 'DELETE' })
}

/** The WebSocket URL for the live stream, on the same host as the page. */
export function liveUrl(location: Location = window.location): string {
  const scheme = location.protocol === 'https:' ? 'wss:' : 'ws:'
  return `${scheme}//${location.host}${withSource('/api/live')}`
}
