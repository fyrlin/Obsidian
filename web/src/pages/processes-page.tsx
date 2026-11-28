// SPDX-License-Identifier: Apache-2.0

import { ArrowUp, Pause, Play, Search } from 'lucide-react'
import { useCallback, useMemo, useState } from 'react'
import { Link, useSearchParams } from 'react-router'

import { ProcessTable, ProcessTree, type RowState } from '@/components/process-list'
import { Button } from '@/components/ui/button'
import { Skeleton } from '@/components/ui/skeleton'
import { Switch } from '@/components/ui/switch'
import { ToggleGroup, ToggleGroupItem } from '@/components/ui/toggle-group'
import { useLive, useLiveStore } from '@/hooks/use-live'
import { useNow } from '@/hooks/use-now'
import type { Process } from '@/lib/api'
import { type SortKey, buildTableRows, buildTreeRows } from '@/lib/process-tree'

const SORT_KEYS: SortKey[] = ['name', 'pid', 'user', 'started']

/** Live view of all processes, as a tree (who started whom) or a flat table. */
export function ProcessesPage() {
  const live = useLive()
  const store = useLiveStore()
  const now = useNow()
  const [params, setParams] = useSearchParams()

  // View settings live in the URL, so they survive reloads and can be bookmarked.
  const view = params.get('view') === 'table' ? 'table' : 'tree'
  const showExited = params.get('exited') === '1'
  const query = params.get('q') ?? ''
  const sortParam = params.get('sort') as SortKey | null
  const sort: SortKey = sortParam && SORT_KEYS.includes(sortParam) ? sortParam : 'started'
  const descending = params.get('order') !== 'asc'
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

  // Collapsing is per session. Kernel threads start collapsed: there are many and they rarely matter.
  const [collapseOverrides, setCollapseOverrides] = useState<ReadonlyMap<number, boolean>>(new Map())
  const isCollapsed = useCallback(
    (p: Process) => collapseOverrides.get(p.id) ?? (p.kernelThread && p.pid === 2),
    [collapseOverrides],
  )

  const processes = live.processes.values()
  const treeRows = useMemo(
    () =>
      view === 'tree'
        ? buildTreeRows(live.processes.values(), { showExited, query, isCollapsed, now })
        : [],
    [live.processes, view, showExited, query, isCollapsed, now],
  )
  const tableRows = useMemo(
    () =>
      view === 'table'
        ? buildTableRows(live.processes.values(), { showExited, query, sort, descending, now })
        : [],
    [live.processes, view, showExited, query, sort, descending, now],
  )

  let running = 0
  let exited = 0
  for (const p of processes) {
    if (p.exit) exited++
    else running++
  }

  const state: RowState = { now, firstSeen: live.firstSeen, showExited }
  const shownCount = view === 'tree' ? treeRows.length : tableRows.length

  const footer = live.paused && live.pending > 0 && (
    <div className="pointer-events-none absolute inset-x-0 bottom-4 flex justify-center">
      <button
        type="button"
        onClick={() => store.setPaused(false)}
        className="pointer-events-auto inline-flex items-center gap-1.5 rounded-full border border-primary/40 bg-card px-3.5 py-1.5 text-[13px] shadow-lg hover:bg-muted focus-visible:ring-2 focus-visible:ring-ring focus-visible:outline-none"
      >
        <ArrowUp aria-hidden="true" className="size-3.5 text-primary" />
        {live.pending} {live.pending === 1 ? 'update' : 'updates'} waiting · Resume
      </button>
    </div>
  )

  return (
    <>
      <div className="flex flex-wrap items-end justify-between gap-3">
        <div>
          <h1 className="text-2xl font-semibold tracking-tight">Processes</h1>
          <p className="mt-1 text-sm text-muted-foreground" aria-live="polite">
            {live.loaded
              ? `${running.toLocaleString()} running · ${exited.toLocaleString()} recently exited`
              : 'Loading…'}
          </p>
        </div>
      </div>

      <div className="flex flex-wrap items-center gap-3">
        <ToggleGroup
          aria-label="View"
          value={[view]}
          onValueChange={(value) => value[0] && update({ view: value[0] === 'table' ? 'table' : null })}
          variant="outline"
        >
          <ToggleGroupItem value="tree">Tree</ToggleGroupItem>
          <ToggleGroupItem value="table">Table</ToggleGroupItem>
        </ToggleGroup>

        <label className="flex min-h-9 w-full max-w-72 items-center gap-2 rounded-lg border border-input bg-card px-3 sm:w-72">
          <Search aria-hidden="true" className="size-4 text-muted-foreground" />
          <span className="sr-only">Filter processes</span>
          <input
            type="search"
            value={query}
            onChange={(e) => update({ q: e.target.value })}
            placeholder="Filter: name, PID, user, command"
            className="min-w-0 flex-1 bg-transparent text-sm outline-none placeholder:text-muted-foreground"
          />
        </label>

        <label className="flex min-h-9 items-center gap-2 text-sm">
          <Switch checked={showExited} onCheckedChange={(checked) => update({ exited: checked ? '1' : null })} />
          Show exited
        </label>

        <div className="flex-1" />

        <Button
          variant="outline"
          aria-pressed={live.paused}
          onClick={() => store.setPaused(!live.paused)}
        >
          {live.paused ? <Play aria-hidden="true" /> : <Pause aria-hidden="true" />}
          {live.paused ? 'Resume' : 'Pause'}
        </Button>
      </div>

      {!live.loaded ? (
        <LoadingRows />
      ) : shownCount === 0 ? (
        <EmptyState query={query} onClear={() => update({ q: null })} />
      ) : view === 'tree' ? (
        <ProcessTree
          rows={treeRows}
          state={state}
          footer={footer}
          onToggle={(process, collapse) =>
            setCollapseOverrides((current) => new Map(current).set(process.id, collapse))
          }
        />
      ) : (
        <ProcessTable
          rows={tableRows}
          state={state}
          sort={sort}
          descending={descending}
          footer={footer}
          onSort={(key) =>
            update(
              key === sort
                ? { order: descending ? 'asc' : null }
                : { sort: key === 'started' ? null : key, order: key === 'started' ? null : 'asc' },
            )
          }
        />
      )}
    </>
  )
}

function LoadingRows() {
  return (
    <div className="flex flex-col gap-2 rounded-xl border border-border bg-card p-4" aria-label="Loading processes">
      {Array.from({ length: 10 }, (_, i) => (
        <Skeleton key={i} className="h-6" style={{ width: `${90 - ((i * 13) % 40)}%` }} />
      ))}
    </div>
  )
}

function EmptyState({ query, onClear }: { query: string; onClear: () => void }) {
  return (
    <div className="flex flex-col items-center gap-3 rounded-xl border border-dashed border-border px-6 py-16 text-center">
      {query ? (
        <>
          <p className="text-sm">No process matches “{query}”.</p>
          <Button variant="outline" size="sm" onClick={onClear}>
            Clear filter
          </Button>
        </>
      ) : (
        <>
          <p className="text-sm">No processes to show.</p>
          <p className="max-w-md text-sm text-muted-foreground">
            Obsidian isn’t receiving any data. Check the <Link to="/health" className="underline">Health</Link> page.
          </p>
        </>
      )}
    </div>
  )
}
