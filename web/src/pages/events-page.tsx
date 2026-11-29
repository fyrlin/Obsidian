// SPDX-License-Identifier: Apache-2.0

import { useInfiniteQuery, useQuery } from '@tanstack/react-query'
import { Download, Search, X } from 'lucide-react'
import { useSearchParams } from 'react-router'

import { EventHistogram } from '@/components/event-histogram'
import { Button } from '@/components/ui/button'
import { Skeleton } from '@/components/ui/skeleton'
import { ToggleGroup, ToggleGroupItem } from '@/components/ui/toggle-group'
import { useNow } from '@/hooks/use-now'
import { useStatus } from '@/hooks/use-status'
import {
  type EventKind,
  type HistoryEvent,
  type HistoryQuery,
  exportUrl,
  fetchEvents,
  fetchHistogram,
} from '@/lib/api'
import { SERIES } from '@/lib/event-series'
import { formatDateTime, formatTime } from '@/lib/format'
import { cn } from '@/lib/utils'

const RANGES = [
  { value: '15m', label: 'Last 15 minutes', ms: 15 * 60_000 },
  { value: '1h', label: 'Last hour', ms: 3600_000 },
  { value: '6h', label: 'Last 6 hours', ms: 6 * 3600_000 },
  { value: '24h', label: 'Last 24 hours', ms: 24 * 3600_000 },
  { value: '7d', label: 'Last 7 days', ms: 7 * 24 * 3600_000 },
  { value: '30d', label: 'Last 30 days', ms: 30 * 24 * 3600_000 },
] as const

const KINDS: EventKind[] = ['exec', 'fork', 'exit']
const HISTOGRAM_BUCKETS = 120

/** The full, searchable history of process events. */
export function EventsPage() {
  const [params, setParams] = useSearchParams()
  const status = useStatus()
  // Relative ranges ("last hour") move with the clock, which also refreshes the page.
  const now = Math.floor(useNow(10_000) / 10_000) * 10_000 + 10_000

  const update = (changes: Record<string, string | null>) =>
    setParams(
      (current) => {
        const next = new URLSearchParams(current)
        for (const [key, value] of Object.entries(changes)) {
          if (value === null || value === '') next.delete(key)
          else next.set(key, value)
        }
        return next
      },
      { replace: true },
    )

  const fixedFrom = Number(params.get('from')) || undefined
  const fixedTo = Number(params.get('to')) || undefined
  const zoomed = fixedFrom !== undefined && fixedTo !== undefined
  const range = RANGES.find((r) => r.value === params.get('range')) ?? RANGES[1]
  const kinds = (params.get('kind') ?? '').split(',').filter((k): k is EventKind => KINDS.includes(k as EventKind))
  const query: HistoryQuery = {
    from: zoomed ? fixedFrom : now - range.ms,
    to: zoomed ? fixedTo : now,
    kinds,
    user: params.get('user') ?? undefined,
    pid: Number(params.get('pid')) || undefined,
    q: params.get('q') ?? undefined,
  }

  const historyOff = status.data && !status.data.history.enabled
  const histogram = useQuery({
    queryKey: ['histogram', query],
    queryFn: ({ signal }) => fetchHistogram(query, HISTOGRAM_BUCKETS, signal),
    enabled: !historyOff,
    placeholderData: (previous) => previous,
  })
  const events = useInfiniteQuery({
    queryKey: ['events', query],
    queryFn: ({ pageParam, signal }) => fetchEvents(query, pageParam, signal),
    initialPageParam: undefined as string | undefined,
    getNextPageParam: (page) => page.next ?? undefined,
    enabled: !historyOff,
    placeholderData: (previous) => previous,
  })
  const rows = events.data?.pages.flatMap((page) => page.events) ?? []

  return (
    <>
      <div>
        <h1 className="text-2xl font-semibold tracking-tight">Events</h1>
        <p className="mt-1 text-sm text-muted-foreground">
          Every process start, program and exit Obsidian has recorded.
        </p>
      </div>

      {historyOff ? (
        <div className="rounded-xl border border-dashed border-border px-6 py-12 text-center">
          <p className="text-sm">History isn’t being saved.</p>
          <p className="mx-auto mt-1 max-w-lg text-sm text-muted-foreground">
            {status.data?.history.note ?? 'The database could not be opened.'} Run Obsidian with sudo, or with
            <code className="mx-1 font-mono">--data-dir</code>pointing to a folder you can write to.
          </p>
        </div>
      ) : (
        <>
          <div className="flex flex-wrap items-center gap-3">
            {zoomed ? (
              <div className="flex min-h-9 items-center gap-2 rounded-lg border border-primary/40 bg-primary/10 pr-1 pl-3 text-sm">
                <span className="font-mono text-xs">
                  {formatDateTime(fixedFrom)} → {formatTime(fixedTo).slice(0, 8)}
                </span>
                <Button
                  variant="ghost"
                  size="icon-sm"
                  aria-label="Zoom out"
                  onClick={() => update({ from: null, to: null })}
                >
                  <X aria-hidden="true" />
                </Button>
              </div>
            ) : (
              <label className="text-sm">
                <span className="sr-only">Time range</span>
                <select
                  value={range.value}
                  onChange={(e) => update({ range: e.target.value === '1h' ? null : e.target.value })}
                  className="min-h-9 rounded-lg border border-input bg-card px-3 text-sm"
                >
                  {RANGES.map((r) => (
                    <option key={r.value} value={r.value}>
                      {r.label}
                    </option>
                  ))}
                </select>
              </label>
            )}

            <ToggleGroup
              multiple
              aria-label="Event types"
              value={kinds}
              onValueChange={(value) => update({ kind: (value as string[]).join(',') || null })}
              variant="outline"
            >
              {KINDS.map((kind) => (
                <ToggleGroupItem key={kind} value={kind}>
                  {kind}
                </ToggleGroupItem>
              ))}
            </ToggleGroup>

            <label className="flex min-h-9 w-full items-center gap-2 rounded-lg border border-input bg-card px-3 sm:w-64">
              <Search aria-hidden="true" className="size-4 text-muted-foreground" />
              <span className="sr-only">Search events</span>
              <input
                type="search"
                value={params.get('q') ?? ''}
                onChange={(e) => update({ q: e.target.value })}
                placeholder="Name, program or arguments"
                className="min-w-0 flex-1 bg-transparent text-sm outline-none placeholder:text-muted-foreground"
              />
            </label>

            <label className="flex min-h-9 items-center gap-2 rounded-lg border border-input bg-card px-3">
              <span className="text-xs text-muted-foreground">User</span>
              <input
                value={params.get('user') ?? ''}
                onChange={(e) => update({ user: e.target.value })}
                placeholder="any"
                className="w-20 bg-transparent text-sm outline-none placeholder:text-muted-foreground"
              />
            </label>

            {query.pid !== undefined && (
              <span className="flex min-h-9 items-center gap-1 rounded-lg border border-input bg-card pr-1 pl-3 text-sm">
                PID <span className="font-mono">{query.pid}</span>
                <Button variant="ghost" size="icon-sm" aria-label="Clear PID filter" onClick={() => update({ pid: null })}>
                  <X aria-hidden="true" />
                </Button>
              </span>
            )}

            <div className="flex-1" />
            <ExportLinks query={query} />
          </div>

          <section aria-label="Event timeline" className="rounded-xl border border-border bg-card p-4">
            {histogram.data ? (
              <EventHistogram
                histogram={histogram.data}
                onSelect={(from, to) => update({ from: String(from), to: String(to) })}
              />
            ) : (
              <Skeleton className="h-[164px]" />
            )}
          </section>

          <EventList
            rows={rows}
            loading={events.isPending}
            error={events.error}
            hasMore={events.hasNextPage}
            loadingMore={events.isFetchingNextPage}
            onMore={() => void events.fetchNextPage()}
            onPid={(pid) => update({ pid: String(pid) })}
          />
        </>
      )}
    </>
  )
}

function ExportLinks({ query }: { query: HistoryQuery }) {
  const formats = [
    { format: 'csv', label: 'CSV' },
    { format: 'json', label: 'JSON' },
    { format: 'recording', label: 'Replay file' },
  ] as const
  return (
    <div className="flex items-center gap-1" role="group" aria-label="Export">
      <Download aria-hidden="true" className="mr-1 size-4 text-muted-foreground" />
      {formats.map(({ format, label }) => (
        <a
          key={format}
          href={exportUrl(query, format)}
          download
          title={
            format === 'recording'
              ? 'A file you can play back with obsidian run --replay'
              : `Download these events as ${label}`
          }
          className="inline-flex min-h-9 items-center rounded-lg border border-input bg-card px-3 text-sm hover:bg-muted focus-visible:ring-2 focus-visible:ring-ring focus-visible:outline-none"
        >
          {label}
        </a>
      ))}
    </div>
  )
}

interface ListProps {
  rows: HistoryEvent[]
  loading: boolean
  error: Error | null
  hasMore: boolean
  loadingMore: boolean
  onMore: () => void
  onPid: (pid: number) => void
}

function EventList({ rows, loading, error, hasMore, loadingMore, onMore, onPid }: ListProps) {
  if (error) return <p className="text-sm text-destructive">Couldn’t load events: {error.message}</p>
  if (loading) {
    return (
      <div className="flex flex-col gap-2" aria-label="Loading events">
        {Array.from({ length: 6 }, (_, i) => (
          <Skeleton key={i} className="h-8" />
        ))}
      </div>
    )
  }
  if (rows.length === 0) {
    return (
      <p className="rounded-xl border border-dashed border-border px-6 py-10 text-center text-sm text-muted-foreground">
        No events match in this time range.
      </p>
    )
  }
  return (
    <section aria-label="Events" className="overflow-x-auto rounded-xl border border-border bg-card">
      <table className="w-full min-w-[860px] text-[13px]">
        <thead>
          <tr className="border-b border-border text-left text-xs text-muted-foreground">
            <th className="px-4 py-2.5 font-medium">Time</th>
            <th className="px-4 py-2.5 font-medium">Event</th>
            <th className="px-4 py-2.5 font-medium">Process</th>
            <th className="px-4 py-2.5 font-medium">PID</th>
            <th className="px-4 py-2.5 font-medium">User</th>
            <th className="px-4 py-2.5 font-medium">Details</th>
          </tr>
        </thead>
        <tbody>
          {rows.map((e) => (
            <EventRow key={e.id} event={e} onPid={onPid} />
          ))}
        </tbody>
      </table>
      {hasMore && (
        <div className="flex justify-center border-t border-border p-3">
          <Button variant="outline" size="sm" onClick={onMore} disabled={loadingMore}>
            {loadingMore ? 'Loading…' : 'Load older events'}
          </Button>
        </div>
      )}
    </section>
  )
}

function EventRow({ event: e, onPid }: { event: HistoryEvent; onPid: (pid: number) => void }) {
  const series = SERIES.find((s) => s.kind === e.kind)
  let details: string
  if (e.kind === 'exec') details = (e.args?.join(' ') || e.exe) ?? ''
  else if (e.kind === 'exit')
    details = e.exitSignal !== null ? `killed by signal ${e.exitSignal}` : `exit code ${e.exitCode ?? '?'}`
  else details = e.kernelThread ? 'kernel thread' : `from PID ${e.ppid}`
  const failed = e.kind === 'exit' && (e.exitSignal !== null || (e.exitCode ?? 0) !== 0)
  return (
    <tr className="border-b border-border/60 last:border-0 hover:bg-muted/50">
      <td className="px-4 py-2 font-mono text-xs whitespace-nowrap text-muted-foreground" title={formatDateTime(e.time)}>
        {formatTime(e.time)}
      </td>
      <td className="px-4 py-2 whitespace-nowrap">
        <span className="inline-flex items-center gap-1.5">
          <span aria-hidden="true" className="size-2 rounded-[2px]" style={{ background: series?.color }} />
          {e.kind}
        </span>
      </td>
      <td className="max-w-48 truncate px-4 py-2">{e.name}</td>
      <td className="px-4 py-2">
        <button
          type="button"
          onClick={() => onPid(e.pid)}
          title="Show only this process"
          className="rounded-sm font-mono text-primary hover:underline focus-visible:ring-2 focus-visible:ring-ring focus-visible:outline-none"
        >
          {e.pid}
        </button>
      </td>
      <td className="px-4 py-2 whitespace-nowrap">{e.user ?? e.uid ?? '—'}</td>
      <td
        className={cn('max-w-[480px] truncate px-4 py-2 font-mono text-xs', failed ? 'text-warning' : 'text-muted-foreground')}
        title={details}
      >
        {details}
      </td>
    </tr>
  )
}
