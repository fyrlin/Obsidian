// SPDX-License-Identifier: Apache-2.0

import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'

import { fakeLive, makeProcess } from '@/test/live'

import { FLUSH_INTERVAL_MS } from './live-store'

beforeEach(() => {
  vi.useFakeTimers()
})

afterEach(() => {
  vi.useRealTimers()
})

/** Lets the snapshot promise resolve and the flush timer fire. */
async function settle() {
  await vi.advanceTimersByTimeAsync(FLUSH_INTERVAL_MS)
}

const init = makeProcess({ pid: 1, name: 'init' })

describe('LiveStore', () => {
  it('loads a snapshot after hello and applies later updates on top', async () => {
    const live = fakeLive({ seq: 5, processes: [init] })
    live.store.start()
    expect(live.store.getView().connection).toBe('connecting')

    live.socket().send({ type: 'hello', seq: 5 })
    await settle()
    let view = live.store.getView()
    expect(view.connection).toBe('live')
    expect(view.loaded).toBe(true)
    expect([...view.processes.values()]).toEqual([init])

    const bash = makeProcess({ pid: 2, name: 'bash', parentId: init.id })
    live.socket().send({ type: 'updates', updates: [{ seq: 6, upsert: [bash] }] })
    await settle()
    view = live.store.getView()
    expect(view.processes.get(bash.id)?.name).toBe('bash')
    expect(view.firstSeen.has(bash.id)).toBe(true)
    expect(view.firstSeen.has(init.id)).toBe(false)

    live.socket().send({ type: 'updates', updates: [{ seq: 7, remove: [bash.id] }] })
    await settle()
    expect(live.store.getView().processes.has(bash.id)).toBe(false)
    live.store.stop()
  })

  it('applies updates that arrived while the snapshot was loading, skipping old ones', async () => {
    const live = fakeLive({ seq: 6, processes: [init] })
    live.store.start()
    live.socket().send({ type: 'hello', seq: 5 })
    // Before the snapshot resolves:
    const early = makeProcess({ pid: 3, name: 'early' })
    const later = makeProcess({ pid: 4, name: 'later' })
    live.socket().send({ type: 'updates', updates: [{ seq: 6, upsert: [early] }, { seq: 7, upsert: [later] }] })
    await settle()
    const processes = live.store.getView().processes
    // seq 6 is already in the snapshot (which doesn't have `early` in this test), 7 is new.
    expect(processes.has(early.id)).toBe(false)
    expect(processes.has(later.id)).toBe(true)
    live.store.stop()
  })

  it('resyncs on a gap in sequence numbers and on reset', async () => {
    const live = fakeLive({ seq: 1, processes: [init] })
    live.store.start()
    live.socket().send({ type: 'hello', seq: 1 })
    await settle()
    expect(live.fetchSnapshot).toHaveBeenCalledTimes(1)

    live.setSnapshot({ seq: 9, processes: [] })
    live.socket().send({ type: 'updates', updates: [{ seq: 5, upsert: [makeProcess({ pid: 7 })] }] })
    await settle()
    expect(live.fetchSnapshot).toHaveBeenCalledTimes(2)
    expect(live.store.getView().processes.size).toBe(0)

    live.socket().send({ type: 'updates', updates: [{ seq: 10, reset: true }] })
    await settle()
    expect(live.fetchSnapshot).toHaveBeenCalledTimes(3)
    live.store.stop()
  })

  it('holds changes back while paused and counts them', async () => {
    const live = fakeLive({ seq: 0, processes: [init] })
    live.store.start()
    live.socket().send({ type: 'hello', seq: 0 })
    await settle()

    live.store.setPaused(true)
    const bash = makeProcess({ pid: 2 })
    live.socket().send({ type: 'updates', updates: [{ seq: 1, upsert: [bash] }, { seq: 2, remove: [init.id] }] })
    await settle()
    let view = live.store.getView()
    expect(view.paused).toBe(true)
    expect(view.pending).toBe(2)
    expect(view.processes.has(bash.id)).toBe(false)

    live.store.setPaused(false)
    view = live.store.getView()
    expect(view.paused).toBe(false)
    expect(view.pending).toBe(0)
    expect(view.processes.has(bash.id)).toBe(true)
    expect(view.processes.has(init.id)).toBe(false)
    live.store.stop()
  })

  it('reconnects after losing the connection and keeps the old data meanwhile', async () => {
    const live = fakeLive({ seq: 0, processes: [init] })
    live.store.start()
    live.socket().send({ type: 'hello', seq: 0 })
    await settle()

    live.socket().close()
    expect(live.store.getView().connection).toBe('reconnecting')
    expect(live.store.getView().processes.size).toBe(1)

    await vi.advanceTimersByTimeAsync(600)
    expect(live.sockets).toHaveLength(2)
    live.socket().send({ type: 'hello', seq: 0 })
    await settle()
    expect(live.store.getView().connection).toBe('live')
    live.store.stop()
  })

  it('computes the event rate from stats', async () => {
    const live = fakeLive()
    live.store.start()
    live.socket().send({ type: 'stats', eventsTotal: 100, running: 1, dropped: null })
    expect(live.store.getView().eventsPerSecond).toBeNull()
    await vi.advanceTimersByTimeAsync(1_000)
    live.socket().send({ type: 'stats', eventsTotal: 150, running: 1, dropped: null })
    expect(live.store.getView().eventsPerSecond).toBe(50)
    live.store.stop()
  })
})
