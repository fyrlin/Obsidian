// SPDX-License-Identifier: Apache-2.0

import { type ReactNode, useEffect, useState } from 'react'

import { fetchSnapshot, liveUrl } from '@/lib/api'
import { LiveContext } from '@/lib/live-context'
import { LiveStore } from '@/lib/live-store'

/** Opens the live connection once, for every page below it. */
export function LiveProvider({ children, store: given }: { children: ReactNode; store?: LiveStore }) {
  const [store] = useState(
    () => given ?? new LiveStore({ connect: () => new WebSocket(liveUrl()), fetchSnapshot: () => fetchSnapshot() }),
  )
  useEffect(() => {
    store.start()
    return () => store.stop()
  }, [store])
  return <LiveContext value={store}>{children}</LiveContext>
}
