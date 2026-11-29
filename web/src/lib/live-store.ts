// SPDX-License-Identifier: Apache-2.0

import type { Dropped, LiveMessage, Process, SignInNotice, Snapshot, Update } from '@/lib/api'
import { NEW_HIGHLIGHT_MS } from '@/lib/process-tree'

/** How often changes are handed to React, at most. */
export const FLUSH_INTERVAL_MS = 250

/** Reconnect delays after a dropped connection, in milliseconds. */
const RECONNECT_DELAYS_MS = [500, 1_000, 2_000, 5_000]

export type ConnectionState =
  /** Not connected yet. */
  | 'connecting'
  /** Connected and in sync. */
  | 'live'
  /** Was connected, lost it, trying again. The data shown is stale. */
  | 'reconnecting'

/** What the UI renders. A new object every time something changed. */
export interface LiveView {
  processes: ReadonlyMap<number, Process>
  /** When each recently started process first appeared (for highlighting). */
  firstSeen: ReadonlyMap<number, number>
  connection: ConnectionState
  /** Whether a snapshot has been loaded at least once. */
  loaded: boolean
  paused: boolean
  /** Updates received while paused, not shown yet. */
  pending: number
  eventsPerSecond: number | null
  dropped: Dropped | null
  /** Other browsers that signed in while this one was open, not dismissed yet. */
  signIns: SignInNotice[]
}

/** The parts of a browser `WebSocket` the store uses (so tests can fake it). */
export interface SocketLike {
  onopen: ((event: Event) => void) | null
  onmessage: ((event: MessageEvent) => void) | null
  onclose: ((event: CloseEvent) => void) | null
  onerror: ((event: Event) => void) | null
  close(): void
}

export interface LiveStoreDeps {
  connect: () => SocketLike
  fetchSnapshot: () => Promise<Snapshot>
  now?: () => number
}

/**
 * Mirrors the backend's process table in the browser.
 *
 * Sync protocol: on connect the server says `hello`; the store then loads a
 * snapshot (which carries a sequence number) and applies every streamed
 * update with a higher number on top. A gap in the numbers, a `reset` or a
 * reconnect triggers a fresh snapshot, so the mirror can't drift.
 */
export class LiveStore {
  private readonly deps: Required<LiveStoreDeps>
  private readonly listeners = new Set<() => void>()
  private socket: SocketLike | null = null
  private stopped = true
  private reconnectAttempt = 0
  private reconnectTimer: ReturnType<typeof setTimeout> | undefined
  private flushTimer: ReturnType<typeof setInterval> | undefined

  /** The working copy, always up to date. */
  private processes = new Map<number, Process>()
  private firstSeen = new Map<number, number>()
  private seq = 0
  /** Updates received before the current snapshot arrived, or null when in sync. */
  private buffer: Update[] | null = null
  private syncGeneration = 0
  private dirty = false
  private pending = 0
  private lastStats: { at: number; total: number } | null = null

  private view: LiveView = {
    processes: new Map(),
    firstSeen: new Map(),
    connection: 'connecting',
    loaded: false,
    paused: false,
    pending: 0,
    eventsPerSecond: null,
    dropped: null,
    signIns: [],
  }

  constructor(deps: LiveStoreDeps) {
    this.deps = { now: () => Date.now(), ...deps }
  }

  start(): void {
    if (!this.stopped) return
    this.stopped = false
    this.open()
    this.flushTimer = setInterval(() => this.flush(), FLUSH_INTERVAL_MS)
  }

  stop(): void {
    this.stopped = true
    clearTimeout(this.reconnectTimer)
    clearInterval(this.flushTimer)
    const socket = this.socket
    this.socket = null
    socket?.close()
  }

  subscribe = (listener: () => void): (() => void) => {
    this.listeners.add(listener)
    return () => this.listeners.delete(listener)
  }

  getView = (): LiveView => this.view

  /**
   * Pauses or resumes the live view. Data keeps syncing in the background
   * while paused; only the screen stops changing.
   */
  setPaused(paused: boolean): void {
    if (paused === this.view.paused) return
    if (!paused) this.pending = 0
    this.publish({ paused, pending: this.pending })
    if (!paused) this.flush()
  }

  /** Hides the sign-in notices. */
  dismissSignIns(): void {
    this.publish({ signIns: [] })
  }

  private open(): void {
    const socket = this.deps.connect()
    this.socket = socket
    socket.onmessage = (event) => {
      if (this.socket !== socket) return
      this.handle(JSON.parse(String(event.data)) as LiveMessage)
    }
    socket.onclose = () => {
      if (this.socket !== socket) return
      this.socket = null
      this.buffer = null
      this.syncGeneration++
      if (this.view.connection === 'live') this.publish({ connection: 'reconnecting' })
      this.scheduleReconnect()
    }
    socket.onerror = () => socket.close()
  }

  private scheduleReconnect(): void {
    if (this.stopped) return
    const delay = RECONNECT_DELAYS_MS[Math.min(this.reconnectAttempt, RECONNECT_DELAYS_MS.length - 1)]
    this.reconnectAttempt++
    this.reconnectTimer = setTimeout(() => this.open(), delay)
  }

  private handle(message: LiveMessage): void {
    switch (message.type) {
      case 'hello':
        void this.resync()
        break
      case 'updates':
        if (this.buffer) this.buffer.push(...message.updates)
        else this.apply(message.updates)
        break
      case 'stats':
        this.updateStats(message.eventsTotal, message.dropped)
        break
      case 'signIn':
        this.publish({ signIns: [...this.view.signIns, { at: message.at, userAgent: message.userAgent }] })
        break
      case 'lagged':
        // The server closes the connection next; reconnecting resyncs.
        break
    }
  }

  /** Loads a fresh snapshot, then replays the updates that arrived meanwhile. */
  private async resync(): Promise<void> {
    const generation = ++this.syncGeneration
    this.buffer = []
    let snapshot: Snapshot
    try {
      snapshot = await this.deps.fetchSnapshot()
    } catch {
      // Treat it like a lost connection: reconnect and try again.
      if (generation === this.syncGeneration) this.socket?.close()
      return
    }
    if (generation !== this.syncGeneration) return
    const buffered = this.buffer ?? []
    this.buffer = null
    this.processes = new Map(snapshot.processes.map((p) => [p.id, p]))
    this.firstSeen.clear()
    this.seq = snapshot.seq
    this.reconnectAttempt = 0
    this.apply(buffered.filter((u) => u.seq > snapshot.seq))
    this.dirty = true
    this.publish({ connection: 'live', loaded: true })
    this.flush(true)
  }

  private apply(updates: Update[]): void {
    const now = this.deps.now()
    for (const update of updates) {
      if (update.seq <= this.seq) continue
      if (update.seq !== this.seq + 1 || update.reset) {
        // Missed something, or everything changed: start over.
        void this.resync()
        return
      }
      this.seq = update.seq
      for (const process of update.upsert ?? []) {
        if (!this.processes.has(process.id)) this.firstSeen.set(process.id, now)
        this.processes.set(process.id, process)
      }
      for (const id of update.remove ?? []) {
        this.processes.delete(id)
        this.firstSeen.delete(id)
      }
      this.dirty = true
      if (this.view.paused) this.pending++
    }
    if (this.view.paused) this.publish({ pending: this.pending })
  }

  private updateStats(total: number, dropped: Dropped | null): void {
    const now = this.deps.now()
    let rate = this.view.eventsPerSecond
    if (this.lastStats && now > this.lastStats.at) {
      rate = Math.max(0, ((total - this.lastStats.total) * 1000) / (now - this.lastStats.at))
    }
    this.lastStats = { at: now, total }
    this.publish({ eventsPerSecond: rate, dropped })
  }

  /** Hands the working copy to React, unless paused. */
  private flush(force = false): void {
    if (!this.dirty || (this.view.paused && !force)) return
    this.dirty = false
    const now = this.deps.now()
    for (const [id, at] of this.firstSeen) {
      if (now - at > NEW_HIGHLIGHT_MS) this.firstSeen.delete(id)
    }
    this.publish({ processes: new Map(this.processes), firstSeen: new Map(this.firstSeen) })
  }

  private publish(changes: Partial<LiveView>): void {
    this.view = { ...this.view, ...changes }
    for (const listener of this.listeners) listener()
  }
}
