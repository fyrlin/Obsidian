// SPDX-License-Identifier: Apache-2.0

import { LoaderCircle } from 'lucide-react'

import { useLive } from '@/hooks/use-live'

/** Shown while the connection to the backend is lost. Live views keep the last data they had. */
export function ConnectionBanner() {
  const { connection } = useLive()
  if (connection !== 'reconnecting') return null
  return (
    <div
      role="status"
      className="flex items-center gap-2 border-b border-warning/40 bg-warning/10 px-4 py-2 text-sm md:px-6"
    >
      <LoaderCircle aria-hidden="true" className="size-4 animate-spin text-warning" />
      <span>
        Lost the connection to Obsidian. Reconnecting… <span className="text-muted-foreground">The data shown is not live.</span>
      </span>
    </div>
  )
}
