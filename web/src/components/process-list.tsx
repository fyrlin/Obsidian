// SPDX-License-Identifier: Apache-2.0

import { useVirtualizer } from '@tanstack/react-virtual'
import { ArrowDown, ArrowUp, ChevronRight } from 'lucide-react'
import { type ReactNode, useRef } from 'react'
import { Link } from 'react-router'

import type { Process } from '@/lib/api'
import { formatTime } from '@/lib/format'
import { NEW_HIGHLIGHT_MS, type SortKey, type TreeRow, commandLine, exitLabel } from '@/lib/process-tree'
import { cn } from '@/lib/utils'

const ROW_HEIGHT = 40
const INDENT_PX = 20
const COLUMNS = 'grid-cols-[minmax(240px,2fr)_80px_110px_minmax(280px,5fr)_150px]'

export interface RowState {
  now: number
  firstSeen: ReadonlyMap<number, number>
  showExited: boolean
}

interface ListProps {
  label: string
  count: number
  header: ReactNode
  renderRow: (index: number) => ReactNode
  footer?: ReactNode
}

/**
 * A virtualised grid: only the rows in view are in the DOM, so thousands of
 * processes scroll smoothly.
 */
function VirtualList({ label, count, header, renderRow, footer }: ListProps) {
  const scrollRef = useRef<HTMLDivElement>(null)
  // The virtualizer is meant to re-render with every scroll; this app doesn't use the React Compiler.
  // oxlint-disable-next-line react/incompatible-library
  const virtualizer = useVirtualizer({
    count,
    getScrollElement: () => scrollRef.current,
    estimateSize: () => ROW_HEIGHT,
    overscan: 12,
  })

  return (
    <div className="relative flex min-h-0 flex-1 flex-col rounded-xl border border-border bg-card">
      <div
        ref={scrollRef}
        role="table"
        aria-label={label}
        aria-rowcount={count + 1}
        className="h-[calc(100svh-17rem)] min-h-80 overflow-auto"
      >
        <div className="min-w-[900px]">
          <div role="rowgroup" className="sticky top-0 z-10 border-b border-border bg-card">
            <div role="row" aria-rowindex={1} className={cn('grid', COLUMNS)}>
              {header}
            </div>
          </div>
          <div role="rowgroup" className="relative" style={{ height: virtualizer.getTotalSize() }}>
            {virtualizer.getVirtualItems().map((item) => (
              <div
                key={item.key}
                role="row"
                aria-rowindex={item.index + 2}
                className={cn('absolute inset-x-0 grid', COLUMNS)}
                style={{ height: ROW_HEIGHT, transform: `translateY(${item.start}px)` }}
              >
                {renderRow(item.index)}
              </div>
            ))}
          </div>
        </div>
      </div>
      {footer}
    </div>
  )
}

function HeaderCell({ children, className }: { children?: ReactNode; className?: string }) {
  return (
    <div role="columnheader" className={cn('flex items-center px-4 py-2.5 text-xs font-medium text-muted-foreground', className)}>
      {children}
    </div>
  )
}

function Cell({ children, className, title }: { children?: ReactNode; className?: string; title?: string }) {
  return (
    <div role="cell" title={title} className={cn('flex min-w-0 items-center border-b border-border/60 px-4 text-[13px]', className)}>
      {children}
    </div>
  )
}

/** The status cell: running, or how it exited. */
function StatusCell({ process }: { process: Process }) {
  const exit = exitLabel(process)
  return (
    <Cell className="text-xs text-muted-foreground">
      {exit ? (
        <span className={cn(process.exit?.code !== 0 && 'text-warning')}>exited · {exit}</span>
      ) : (
        <span className="text-success">running</span>
      )}
    </Cell>
  )
}

/** The cells shared by tree and table rows; the first and last cells differ. */
function ProcessCells({ process, nameCell, lastCell }: { process: Process; nameCell: ReactNode; lastCell: ReactNode }) {
  const command = commandLine(process)
  return (
    <>
      {nameCell}
      <Cell className="font-mono tabular-nums text-muted-foreground">{process.pid}</Cell>
      <Cell className="truncate">{process.user ?? process.uid ?? '?'}</Cell>
      <Cell className="font-mono text-xs text-muted-foreground" title={command}>
        <span className="truncate">{command}</span>
      </Cell>
      {lastCell}
    </>
  )
}

function ProcessName({ process, state }: { process: Process; state: RowState }) {
  const seen = state.firstSeen.get(process.id)
  const isNew = seen !== undefined && state.now - seen < NEW_HIGHLIGHT_MS
  return (
    <>
      <Link
        to={`/processes/${process.id}`}
        className={cn(
          'truncate rounded-sm hover:underline focus-visible:ring-2 focus-visible:ring-ring focus-visible:outline-none',
          process.kernelThread && 'text-muted-foreground italic',
        )}
      >
        {process.name || `[${process.pid}]`}
      </Link>
      {isNew && (
        <span className="ml-2 shrink-0 rounded-sm bg-primary/15 px-1.5 text-[10px] font-semibold tracking-wide text-primary">
          NEW
        </span>
      )}
    </>
  )
}

/** Row styling for new, exited and fading processes. */
function rowTone(process: Process, state: RowState): string {
  const seen = state.firstSeen.get(process.id)
  const isNew = seen !== undefined && state.now - seen < NEW_HIGHLIGHT_MS
  return cn(
    'contents',
    isNew && '[&>*]:bg-primary/8',
    process.exit && '[&>*]:opacity-55',
    process.exit && !state.showExited && '[&>*]:opacity-25 [&>*]:transition-opacity [&>*]:duration-[3000ms]',
    '[&:hover>*]:bg-muted/60',
  )
}

interface TreeProps {
  rows: TreeRow[]
  state: RowState
  onToggle: (process: Process, collapse: boolean) => void
  footer?: ReactNode
}

/** The process tree: who started whom, with collapsible branches. */
export function ProcessTree({ rows, state, onToggle, footer }: TreeProps) {
  return (
    <VirtualList
      label="Process tree"
      count={rows.length}
      footer={footer}
      header={
        <>
          <HeaderCell>Process</HeaderCell>
          <HeaderCell>PID</HeaderCell>
          <HeaderCell>User</HeaderCell>
          <HeaderCell>Command</HeaderCell>
          <HeaderCell>Status</HeaderCell>
        </>
      }
      renderRow={(index) => {
        const row = rows[index]
        const { process } = row
        return (
          <div className={rowTone(process, state)}>
            <ProcessCells
              process={process}
              lastCell={<StatusCell process={process} />}
              nameCell={
                <Cell>
                  <span style={{ width: row.depth * INDENT_PX }} className="shrink-0" />
                  {row.hasChildren ? (
                    <button
                      type="button"
                      aria-expanded={!row.collapsed}
                      aria-label={`${row.collapsed ? 'Expand' : 'Collapse'} ${process.name}`}
                      onClick={() => onToggle(process, !row.collapsed)}
                      className="-ml-1 mr-1 grid size-6 shrink-0 place-items-center rounded-sm text-muted-foreground hover:bg-muted hover:text-foreground focus-visible:ring-2 focus-visible:ring-ring focus-visible:outline-none"
                    >
                      <ChevronRight
                        aria-hidden="true"
                        className={cn('size-4 transition-transform', !row.collapsed && 'rotate-90')}
                      />
                    </button>
                  ) : (
                    <span className="mr-1 w-5 shrink-0" />
                  )}
                  <ProcessName process={process} state={state} />
                  {row.collapsed && (
                    <span className="ml-2 shrink-0 rounded-full bg-muted px-1.5 text-[11px] text-muted-foreground">
                      +{row.hiddenCount}
                    </span>
                  )}
                </Cell>
              }
            />
          </div>
        )
      }}
    />
  )
}

interface TableProps {
  rows: Process[]
  state: RowState
  sort: SortKey
  descending: boolean
  onSort: (key: SortKey) => void
  footer?: ReactNode
}

/** A flat, sortable list of processes. */
export function ProcessTable({ rows, state, sort, descending, onSort, footer }: TableProps) {
  const sortable = (key: SortKey, label: string) => (
    <HeaderCell>
      <button
        type="button"
        onClick={() => onSort(key)}
        aria-sort={sort === key ? (descending ? 'descending' : 'ascending') : undefined}
        className="-mx-1 inline-flex items-center gap-1 rounded-sm px-1 hover:text-foreground focus-visible:ring-2 focus-visible:ring-ring focus-visible:outline-none"
      >
        {label}
        {sort === key &&
          (descending ? (
            <ArrowDown aria-hidden="true" className="size-3" />
          ) : (
            <ArrowUp aria-hidden="true" className="size-3" />
          ))}
      </button>
    </HeaderCell>
  )
  return (
    <VirtualList
      label="Processes"
      count={rows.length}
      footer={footer}
      header={
        <>
          {sortable('name', 'Process')}
          {sortable('pid', 'PID')}
          {sortable('user', 'User')}
          <HeaderCell>Command</HeaderCell>
          {sortable('started', 'Started')}
        </>
      }
      renderRow={(index) => {
        const process = rows[index]
        return (
          <div className={rowTone(process, state)}>
            <ProcessCells
              process={process}
              nameCell={
                <Cell>
                  <ProcessName process={process} state={state} />
                </Cell>
              }
              lastCell={
                <Cell className="font-mono text-xs tabular-nums text-muted-foreground">
                  {process.startedAt ? formatTime(process.startedAt) : '—'}
                  {process.exit && <span className="ml-2 font-sans">exited</span>}
                </Cell>
              }
            />
          </div>
        )
      }}
    />
  )
}
