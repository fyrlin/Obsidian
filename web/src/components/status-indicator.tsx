// SPDX-License-Identifier: Apache-2.0

import { useQuery } from '@tanstack/react-query'
import { Link } from 'react-router'

import { fetchHealth } from '@/lib/api'
import { cn } from '@/lib/utils'

/**
 * The top-bar pill showing whether the backend is reachable.
 */
export function StatusIndicator() {
  const health = useQuery({
    queryKey: ['health'],
    queryFn: ({ signal }) => fetchHealth(signal),
    refetchInterval: 5_000,
    retry: false,
  })

  const state = health.isPending ? 'checking' : health.isSuccess ? 'online' : 'offline'
  const label = { checking: 'Connecting…', online: 'Connected', offline: 'Backend offline' }[state]

  return (
    <Link
      to="/health"
      aria-live="polite"
      className={cn(
        'inline-flex min-h-9 items-center gap-2 rounded-full border px-3.5 text-[13px] whitespace-nowrap transition-colors',
        state === 'online' && 'border-success/30 bg-success/10 text-foreground',
        state === 'offline' && 'border-destructive/40 bg-destructive/10 text-foreground',
        state === 'checking' && 'border-border bg-muted text-muted-foreground',
      )}
    >
      <span
        aria-hidden="true"
        className={cn(
          'size-2 rounded-full',
          state === 'online' && 'bg-success shadow-[0_0_0_4px_color-mix(in_oklab,var(--success)_20%,transparent)]',
          state === 'offline' && 'bg-destructive',
          state === 'checking' && 'bg-muted-foreground',
        )}
      />
      {label}
      {health.data && <span className="font-mono text-muted-foreground">v{health.data.version}</span>}
    </Link>
  )
}
