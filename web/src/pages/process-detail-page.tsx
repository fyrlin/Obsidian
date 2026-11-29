// SPDX-License-Identifier: Apache-2.0

import { useQuery } from '@tanstack/react-query'
import { ChevronLeft, ChevronRight } from 'lucide-react'
import type { ReactNode } from 'react'
import { Link, useParams } from 'react-router'

import { ProcessTimeline } from '@/components/process-timeline'
import { Badge } from '@/components/ui/badge'
import { Skeleton } from '@/components/ui/skeleton'
import { Tabs, TabsContent, TabsList, TabsTrigger } from '@/components/ui/tabs'
import { useLive } from '@/hooks/use-live'
import { useNow } from '@/hooks/use-now'
import { ApiError, type Process, fetchProcess } from '@/lib/api'
import { formatDateTime, formatDuration } from '@/lib/format'
import { ancestry, commandLine, exitLabel } from '@/lib/process-tree'
import { cn } from '@/lib/utils'

/** Everything about one process: what it runs, where it came from, what it started. */
export function ProcessDetailPage() {
  const id = Number(useParams().id)
  const live = useLive()
  const fromLive = live.processes.get(id)

  // Live data covers running and recently exited processes. Anything else
  // (or a direct link opened before the live data arrived) is fetched.
  const fetched = useQuery({
    queryKey: ['process', id],
    queryFn: ({ signal }) => fetchProcess(id, signal),
    enabled: Number.isFinite(id) && live.loaded && !fromLive,
    retry: false,
  })

  if (!Number.isFinite(id)) return <NotFound />
  if (fromLive) {
    const children = [...live.processes.values()].filter((p) => p.parentId === id)
    return <Detail process={fromLive} ancestors={ancestry(fromLive, live.processes)} started={children} />
  }
  if (fetched.data) {
    const { process, ancestors, children } = fetched.data
    return <Detail process={process} ancestors={ancestors} started={children} />
  }
  if (fetched.error instanceof ApiError && fetched.error.status === 404) return <NotFound />
  if (fetched.error) {
    return <p className="text-sm text-destructive">Couldn’t load this process: {fetched.error.message}</p>
  }
  return (
    <div className="flex flex-col gap-3" aria-label="Loading process">
      <Skeleton className="h-8 w-64" />
      <Skeleton className="h-24" />
    </div>
  )
}

/** `started` is the processes this one started (its child processes). */
function Detail({ process, ancestors, started }: { process: Process; ancestors: Process[]; started: Process[] }) {
  const now = useNow()
  const exit = exitLabel(process)
  const end = process.exit?.at ?? now
  const runtime = process.startedAt ? formatDuration(end - process.startedAt) : null

  return (
    <>
      <div className="flex flex-col gap-3">
        <Link
          to="/processes"
          className="inline-flex w-fit items-center gap-1 text-sm text-muted-foreground hover:text-foreground"
        >
          <ChevronLeft aria-hidden="true" className="size-4" />
          Processes
        </Link>
        <div className="flex flex-wrap items-center gap-3">
          <h1 className="text-2xl font-semibold tracking-tight break-all">{process.name || `PID ${process.pid}`}</h1>
          <Badge variant="outline" className="font-mono">
            PID {process.pid}
          </Badge>
          {process.exit ? (
            <Badge variant="outline" className={cn(process.exit.code !== 0 && 'border-warning/50 text-warning')}>
              Exited · {exit}
            </Badge>
          ) : (
            <Badge variant="outline" className="border-success/40 text-success">
              Running
            </Badge>
          )}
          {process.kernelThread && <Badge variant="secondary">Kernel thread</Badge>}
        </div>
        <Ancestry process={process} ancestors={ancestors} />
      </div>

      <section aria-label="Details" className="rounded-xl border border-border bg-card p-4 md:p-5">
        <p className="text-xs font-medium text-muted-foreground">Command line</p>
        <pre className="mt-1.5 rounded-lg bg-muted/60 px-3 py-2 font-mono text-[13px] break-all whitespace-pre-wrap">
          {commandLine(process)}
        </pre>
        <dl className="mt-4 grid grid-cols-[repeat(auto-fill,minmax(200px,1fr))] gap-x-6 gap-y-4 text-sm">
          <Fact label="Program" mono>
            {process.exe ?? '—'}
          </Fact>
          <Fact label="User">
            {process.user ?? '—'}
            {process.uid !== null && <span className="text-muted-foreground"> ({process.uid})</span>}
          </Fact>
          <Fact label="Group ID" mono>
            {process.gid ?? '—'}
          </Fact>
          <Fact label="Started">{process.startedAt ? formatDateTime(process.startedAt) : 'Unknown'}</Fact>
          <Fact label={process.exit ? 'Ran for' : 'Running for'}>{runtime ?? '—'}</Fact>
          {process.exit && <Fact label="Exited">{formatDateTime(process.exit.at)}</Fact>}
          <Fact label="Parent PID" mono>
            {process.ppid}
          </Fact>
        </dl>
      </section>

      <Tabs defaultValue="children">
        <TabsList>
          <TabsTrigger value="children">Children ({started.length})</TabsTrigger>
          <TabsTrigger value="timeline">Timeline</TabsTrigger>
          {['Network', 'Files', 'Alerts'].map((name) => (
            <TabsTrigger key={name} value={name.toLowerCase()} disabled title="Coming in a later version">
              {name}
            </TabsTrigger>
          ))}
        </TabsList>
        <TabsContent value="children" className="mt-3">
          <ChildList processes={started} />
        </TabsContent>
        <TabsContent value="timeline" className="mt-3">
          <ProcessTimeline process={process} />
        </TabsContent>
      </Tabs>
    </>
  )
}

/** `systemd › sshd › zsh › curl`, each a link. */
function Ancestry({ process, ancestors }: { process: Process; ancestors: Process[] }) {
  return (
    <nav aria-label="Ancestry">
      <ol className="flex flex-wrap items-center gap-1 text-sm">
        {ancestors.map((p) => (
          <li key={p.id} className="flex items-center gap-1">
            <Link
              to={`/processes/${p.id}`}
              className={cn('rounded-sm text-primary hover:underline', p.exit && 'opacity-70')}
            >
              {p.name}
            </Link>
            <ChevronRight aria-hidden="true" className="size-3.5 text-muted-foreground" />
          </li>
        ))}
        <li aria-current="page" className="font-medium">
          {process.name}
        </li>
        {ancestors.length === 0 && (
          <li className="text-muted-foreground">· no known parent</li>
        )}
      </ol>
    </nav>
  )
}

function Fact({ label, mono, children }: { label: string; mono?: boolean; children: ReactNode }) {
  return (
    <div className="min-w-0">
      <dt className="text-xs text-muted-foreground">{label}</dt>
      <dd className={cn('mt-0.5 break-all', mono && 'font-mono text-[13px]')}>{children}</dd>
    </div>
  )
}

function ChildList({ processes }: { processes: Process[] }) {
  if (processes.length === 0) {
    return <p className="py-6 text-sm text-muted-foreground">This process hasn’t started any others.</p>
  }
  return (
    <ul className="divide-y divide-border rounded-xl border border-border bg-card">
      {processes.map((p) => (
        <li key={p.id} className={cn('flex min-h-10 items-center gap-4 px-4 text-[13px]', p.exit && 'opacity-60')}>
          <Link to={`/processes/${p.id}`} className="w-40 shrink-0 truncate hover:underline">
            {p.name}
          </Link>
          <span className="w-16 shrink-0 font-mono text-muted-foreground">{p.pid}</span>
          <span className="min-w-0 flex-1 truncate font-mono text-xs text-muted-foreground">{commandLine(p)}</span>
          <span className="shrink-0 text-xs text-muted-foreground">{p.exit ? `exited · ${exitLabel(p)}` : 'running'}</span>
        </li>
      ))}
    </ul>
  )
}

function NotFound() {
  return (
    <div className="flex flex-col items-start gap-2">
      <h1 className="text-2xl font-semibold tracking-tight">Process not found</h1>
      <p className="text-sm text-muted-foreground">
        It may have exited a while ago. Obsidian keeps only recent processes in memory for now.
      </p>
      <Link to="/processes" className="text-sm text-primary hover:underline">
        Back to Processes
      </Link>
    </div>
  )
}
