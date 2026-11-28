// SPDX-License-Identifier: Apache-2.0

// Test helpers: a fake backend for the live store.

import { vi } from 'vitest'

import type { LiveMessage, Process, Snapshot } from '@/lib/api'
import { LiveStore, type SocketLike } from '@/lib/live-store'

/** A WebSocket the test controls. */
export class FakeSocket implements SocketLike {
  onopen: ((event: Event) => void) | null = null
  onmessage: ((event: MessageEvent) => void) | null = null
  onclose: ((event: CloseEvent) => void) | null = null
  onerror: ((event: Event) => void) | null = null
  closed = false

  send(message: LiveMessage): void {
    this.onmessage?.(new MessageEvent('message', { data: JSON.stringify(message) }))
  }

  close(): void {
    if (this.closed) return
    this.closed = true
    this.onclose?.(new CloseEvent('close'))
  }
}

let nextId = 1

/** A process with sensible defaults. */
export function makeProcess(fields: Partial<Process> & { pid: number }): Process {
  return {
    id: nextId++,
    ppid: 0,
    parentId: null,
    name: `proc${fields.pid}`,
    exe: null,
    args: [],
    argsTruncated: false,
    uid: 1000,
    user: 'nyx',
    gid: 1000,
    kernelThread: false,
    startedAt: 1_000,
    exit: null,
    ...fields,
  }
}

/** A store connected to fake sockets, with a snapshot the test can change. */
export function fakeLive(initial: Snapshot = { seq: 0, processes: [] }) {
  const sockets: FakeSocket[] = []
  let snapshot = initial
  const fetchSnapshot = vi.fn(async () => snapshot)
  const store = new LiveStore({
    connect: () => {
      const socket = new FakeSocket()
      sockets.push(socket)
      return socket
    },
    fetchSnapshot,
  })
  return {
    store,
    sockets,
    fetchSnapshot,
    socket: () => sockets[sockets.length - 1],
    setSnapshot: (next: Snapshot) => {
      snapshot = next
    },
  }
}
