// SPDX-License-Identifier: Apache-2.0

import type { Process } from '@/lib/api'

/** How long an exited process stays visible (fading) when "show exited" is off. */
export const EXIT_FADE_MS = 3_000

/** How long a new process is highlighted. */
export const NEW_HIGHLIGHT_MS = 3_000

/** The command line for display: arguments, or the program, or `[name]` for kernel threads. */
export function commandLine(process: Process): string {
  if (process.args.length > 0) {
    const line = process.args.join(' ')
    return process.argsTruncated ? `${line} …` : line
  }
  if (process.exe) return process.exe
  return `[${process.name}]`
}

/** How an exit is shown: "code 0" or "signal 9". */
export function exitLabel(process: Process): string | null {
  const exit = process.exit
  if (!exit) return null
  if (exit.signal !== null) return `signal ${exit.signal}`
  if (exit.code !== null) return `code ${exit.code}`
  return 'exit not seen'
}

/** Whether a process matches a search: name, PID, user or command line. */
export function matches(process: Process, query: string): boolean {
  const q = query.trim().toLowerCase()
  if (!q) return true
  return (
    process.name.toLowerCase().includes(q) ||
    String(process.pid) === q ||
    (process.user?.toLowerCase().includes(q) ?? false) ||
    commandLine(process).toLowerCase().includes(q)
  )
}

/** Whether a process is shown at all, given the "show exited" setting. */
export function isVisible(process: Process, showExited: boolean, now: number): boolean {
  if (!process.exit || showExited) return true
  return now - process.exit.at < EXIT_FADE_MS
}

export interface TreeRow {
  process: Process
  depth: number
  hasChildren: boolean
  collapsed: boolean
  /** Visible descendants hidden because this row is collapsed. */
  hiddenCount: number
}

export interface TreeOptions {
  showExited: boolean
  query: string
  /** Whether a process's children are folded away. */
  isCollapsed: (process: Process) => boolean
  now: number
}

/** Children of each process, ordered by start time, plus the roots. */
export function childIndex(processes: Iterable<Process>): {
  roots: Process[]
  children: Map<number, Process[]>
} {
  const all = new Map<number, Process>()
  for (const p of processes) all.set(p.id, p)
  const roots: Process[] = []
  const children = new Map<number, Process[]>()
  for (const p of all.values()) {
    if (p.parentId !== null && all.has(p.parentId)) {
      const list = children.get(p.parentId)
      if (list) list.push(p)
      else children.set(p.parentId, [p])
    } else {
      roots.push(p)
    }
  }
  const order = (a: Process, b: Process) => (a.startedAt ?? 0) - (b.startedAt ?? 0) || a.pid - b.pid
  roots.sort(order)
  for (const list of children.values()) list.sort(order)
  return { roots, children }
}

/**
 * Flattens the process tree into the rows to render, depth-first.
 *
 * A process is shown if it's visible itself or has a visible descendant, so
 * an exited parent stays in place while its children run. With a search
 * query, only matches and their ancestors are shown, and everything is
 * expanded.
 */
export function buildTreeRows(processes: Iterable<Process>, options: TreeOptions): TreeRow[] {
  const { roots, children } = childIndex(processes)
  const searching = options.query.trim() !== ''

  // Count of shown nodes in each subtree (including the node), or 0 if hidden.
  const shownCount = new Map<number, number>()
  const count = (p: Process): number => {
    let total = 0
    for (const child of children.get(p.id) ?? []) total += count(child)
    const self = isVisible(p, options.showExited, options.now) && matches(p, options.query)
    const shown = self || total > 0 ? total + 1 : 0
    shownCount.set(p.id, shown)
    return shown
  }
  for (const root of roots) count(root)

  const rows: TreeRow[] = []
  const walk = (p: Process, depth: number) => {
    const shown = shownCount.get(p.id) ?? 0
    if (shown === 0) return
    const kids = (children.get(p.id) ?? []).filter((c) => (shownCount.get(c.id) ?? 0) > 0)
    const collapsed = !searching && kids.length > 0 && options.isCollapsed(p)
    rows.push({ process: p, depth, hasChildren: kids.length > 0, collapsed, hiddenCount: collapsed ? shown - 1 : 0 })
    if (!collapsed) for (const child of kids) walk(child, depth + 1)
  }
  for (const root of roots) walk(root, 0)
  return rows
}

export type SortKey = 'name' | 'pid' | 'user' | 'started'

export interface TableOptions {
  showExited: boolean
  query: string
  sort: SortKey
  descending: boolean
  now: number
}

/** A flat, sorted, filtered list. */
export function buildTableRows(processes: Iterable<Process>, options: TableOptions): Process[] {
  const rows = [...processes].filter(
    (p) => isVisible(p, options.showExited, options.now) && matches(p, options.query),
  )
  const key: Record<SortKey, (a: Process, b: Process) => number> = {
    name: (a, b) => a.name.localeCompare(b.name) || a.pid - b.pid,
    pid: (a, b) => a.pid - b.pid,
    user: (a, b) => (a.user ?? String(a.uid ?? '')).localeCompare(b.user ?? String(b.uid ?? '')) || a.pid - b.pid,
    started: (a, b) => (a.startedAt ?? 0) - (b.startedAt ?? 0) || a.pid - b.pid,
  }
  rows.sort(key[options.sort])
  if (options.descending) rows.reverse()
  return rows
}

/** The chain from the oldest ancestor down to (not including) `process`. */
export function ancestry(process: Process, byId: ReadonlyMap<number, Process>): Process[] {
  const chain: Process[] = []
  const seen = new Set<number>()
  let parent = process.parentId === null ? undefined : byId.get(process.parentId)
  while (parent && !seen.has(parent.id)) {
    seen.add(parent.id)
    chain.push(parent)
    parent = parent.parentId === null ? undefined : byId.get(parent.parentId)
  }
  return chain.reverse()
}
