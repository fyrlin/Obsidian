// SPDX-License-Identifier: Apache-2.0

import { use, useSyncExternalStore } from 'react'

import { LiveContext } from '@/lib/live-context'
import type { LiveStore, LiveView } from '@/lib/live-store'

/** The live connection itself, for pausing and resuming. */
export function useLiveStore(): LiveStore {
  const store = use(LiveContext)
  if (!store) throw new Error('useLiveStore must be used inside <LiveProvider>')
  return store
}

/** The current live data. Re-renders at most a few times per second. */
export function useLive(): LiveView {
  const store = useLiveStore()
  return useSyncExternalStore(store.subscribe, store.getView)
}
