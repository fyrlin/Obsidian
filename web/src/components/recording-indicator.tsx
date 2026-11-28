// SPDX-License-Identifier: Apache-2.0

import { useQuery } from '@tanstack/react-query'
import { Link } from 'react-router'

import { useLive } from '@/hooks/use-live'
import { fetchStatus } from '@/lib/api'
import { formatRate } from '@/lib/format'
import { cn } from '@/lib/utils'

type Tone = 'recording' | 'replay' | 'warning' | 'muted'

/**
 * The top-bar pill: whether Obsidian is recording, how busy the system is,
 * and whether the data on screen is live. Links to the Health page.
 */
export function RecordingIndicator() {
  const live = useLive()
  const status = useQuery({
    // Refetched on every (re)connect, in case the backend restarted in another mode.
    queryKey: ['status', live.connection],
    queryFn: ({ signal }) => fetchStatus(signal),
    enabled: live.connection === 'live',
    staleTime: Infinity,
  })

  const rate = live.eventsPerSecond === null ? null : `${formatRate(live.eventsPerSecond)} ev/s`
  let tone: Tone
  let label: string
  let detail: string | null = null
  if (live.connection === 'connecting') {
    tone = 'muted'
    label = 'Connecting…'
  } else if (live.connection === 'reconnecting') {
    tone = 'warning'
    label = 'Backend offline'
  } else if (!status.data) {
    // Connected, but not yet known whether this is live or a replay: don't guess.
    tone = 'muted'
    label = 'Connected'
  } else if (status.data.mode === 'replay') {
    tone = 'replay'
    label = 'Replay'
    detail = rate
  } else if (status.data?.mode === 'unavailable') {
    tone = 'warning'
    label = 'Not recording'
  } else {
    tone = 'recording'
    label = 'Recording'
    detail = rate
  }

  const title =
    status.data?.mode === 'replay'
      ? `Playing back ${status.data.detail ?? 'a recording'}`
      : status.data?.mode === 'unavailable'
        ? (status.data.detail ?? 'The kernel probes are not loaded')
        : undefined

  return (
    <Link
      to="/health"
      title={title}
      aria-live="polite"
      className={cn(
        'inline-flex min-h-9 items-center gap-2 rounded-full border px-3.5 text-[13px] whitespace-nowrap transition-colors',
        'focus-visible:ring-2 focus-visible:ring-ring focus-visible:outline-none',
        tone === 'recording' && 'border-destructive/35 bg-destructive/10 text-foreground',
        tone === 'replay' && 'border-primary/40 bg-primary/10 text-foreground',
        tone === 'warning' && 'border-warning/40 bg-warning/10 text-foreground',
        tone === 'muted' && 'border-border bg-muted text-muted-foreground',
      )}
    >
      <span
        aria-hidden="true"
        className={cn(
          'size-2 rounded-full',
          tone === 'recording' && 'animate-pulse bg-destructive',
          tone === 'replay' && 'bg-primary',
          tone === 'warning' && 'bg-warning',
          tone === 'muted' && 'bg-muted-foreground',
        )}
      />
      {label}
      {detail && <span className="font-mono text-muted-foreground">{detail}</span>}
    </Link>
  )
}
