// SPDX-License-Identifier: Apache-2.0

import { useQuery } from '@tanstack/react-query'
import { Link } from 'react-router'

import { Skeleton } from '@/components/ui/skeleton'
import { type Process, fetchEvents } from '@/lib/api'
import { SERIES } from '@/lib/event-series'
import { formatTime } from '@/lib/format'
import { eventsLink } from '@/lib/links'

/** Everything recorded about one process, oldest first. */
export function ProcessTimeline({ process }: { process: Process }) {
  // The PID alone could match an older process that had the same PID, so
  // limit the search to this process's lifetime (with a second of slack).
  const from = process.startedAt ? process.startedAt - 1_000 : undefined
  const to = process.exit ? process.exit.at + 1_000 : undefined
  const events = useQuery({
    queryKey: ['timeline', process.pid, from, to],
    queryFn: ({ signal }) => fetchEvents({ pid: process.pid, from, to }, undefined, signal),
    refetchInterval: process.exit ? false : 5_000,
  })

  if (events.isPending) return <Skeleton className="h-24" />
  if (events.error) {
    return (
      <p className="py-6 text-sm text-muted-foreground">
        No history available{events.error.message.includes('503') ? ': history isn’t being saved' : ''}.
      </p>
    )
  }
  const rows = [...events.data.events].reverse()
  if (rows.length === 0) {
    return (
      <p className="py-6 text-sm text-muted-foreground">
        Nothing recorded for this process yet. It may have started before Obsidian did.
      </p>
    )
  }
  return (
    <div className="flex flex-col gap-2">
      <ol className="relative ml-2 border-l border-border">
        {rows.map((e) => {
          const color = SERIES.find((s) => s.kind === e.kind)?.color
          let text: string
          if (e.kind === 'fork') text = `Created by PID ${e.ppid}`
          else if (e.kind === 'exec') text = `Ran ${(e.args?.join(' ') || e.exe) ?? 'a program'}`
          else text = e.exitSignal !== null ? `Killed by signal ${e.exitSignal}` : `Exited with code ${e.exitCode ?? '?'}`
          return (
            <li key={e.id} className="relative py-2 pl-5">
              <span
                aria-hidden="true"
                className="absolute top-3.5 -left-[5px] size-2.5 rounded-full ring-2 ring-background"
                style={{ background: color }}
              />
              <p className="font-mono text-xs text-muted-foreground">{formatTime(e.time)}</p>
              <p className="font-mono text-[13px] break-all">{text}</p>
            </li>
          )
        })}
      </ol>
      <Link to={eventsLink(process.pid, from, to)} className="w-fit text-sm text-primary hover:underline">
        Open in Events
      </Link>
    </div>
  )
}
