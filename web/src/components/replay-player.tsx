// SPDX-License-Identifier: Apache-2.0

import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query'
import { Pause, Play, Repeat } from 'lucide-react'
import { useState } from 'react'

import { Button } from '@/components/ui/button'
import { useStatus } from '@/hooks/use-status'
import { type ReplayCommand, type ReplayState, fetchReplay, sendReplay } from '@/lib/api'
import { cn } from '@/lib/utils'

const SPEEDS: { label: string; value: number | 'max' }[] = [
  { label: '0.5×', value: 0.5 },
  { label: '1×', value: 1 },
  { label: '2×', value: 2 },
  { label: '5×', value: 5 },
  { label: '10×', value: 10 },
  { label: 'Max', value: 'max' },
]

/** `1:05` */
function clock(ms: number): string {
  const s = Math.floor(ms / 1000)
  return `${Math.floor(s / 60)}:${String(s % 60).padStart(2, '0')}`
}

/** Playback controls, shown only while Obsidian is replaying a recording. */
export function ReplayPlayer() {
  const status = useStatus()
  const replaying = status.data?.mode === 'replay'
  const queryClient = useQueryClient()
  const state = useQuery({
    queryKey: ['replay'],
    queryFn: ({ signal }) => fetchReplay(signal),
    enabled: replaying,
    refetchInterval: 500,
  })
  const command = useMutation({
    mutationFn: (command: ReplayCommand) => sendReplay(command),
    onSuccess: (next: ReplayState) => queryClient.setQueryData(['replay'], next),
  })
  // While dragging the slider, show where it's dragged to, not where playback is.
  const [scrub, setScrub] = useState<number | null>(null)

  if (!replaying || !state.data) return null
  const replay = state.data
  const position = scrub ?? replay.positionMs
  const speedValue = replay.speed === null ? 'max' : String(replay.speed)
  const commit = () => {
    if (scrub !== null) command.mutate({ action: 'seek', positionMs: scrub })
    setScrub(null)
  }

  return (
    <section
      aria-label="Replay controls"
      className="flex flex-wrap items-center gap-x-4 gap-y-2 border-b border-primary/30 bg-primary/5 px-4 py-2 md:px-6"
    >
      <Button
        size="icon-sm"
        aria-label={replay.playing ? 'Pause replay' : 'Play replay'}
        onClick={() => command.mutate({ action: replay.playing ? 'pause' : 'play' })}
      >
        {replay.playing ? <Pause aria-hidden="true" /> : <Play aria-hidden="true" />}
      </Button>

      <div className="flex min-w-60 flex-1 items-center gap-3">
        <span className="font-mono text-xs tabular-nums text-muted-foreground">{clock(position)}</span>
        <input
          type="range"
          aria-label="Replay position"
          min={0}
          max={replay.durationMs}
          step={100}
          value={position}
          onChange={(e) => setScrub(Number(e.target.value))}
          onPointerUp={commit}
          onKeyUp={commit}
          onBlur={() => setScrub(null)}
          className="h-1.5 flex-1 cursor-pointer accent-primary"
        />
        <span className="font-mono text-xs tabular-nums text-muted-foreground">{clock(replay.durationMs)}</span>
      </div>

      <label className="flex items-center gap-2 text-xs text-muted-foreground">
        Speed
        <select
          value={speedValue}
          onChange={(e) =>
            command.mutate({ action: 'speed', value: e.target.value === 'max' ? 'max' : Number(e.target.value) })
          }
          className="min-h-8 rounded-md border border-input bg-card px-2 text-sm text-foreground"
        >
          {SPEEDS.map((s) => (
            <option key={s.label} value={String(s.value)}>
              {s.label}
            </option>
          ))}
        </select>
      </label>

      <Button
        variant="outline"
        size="sm"
        aria-pressed={replay.looping}
        onClick={() => command.mutate({ action: 'loop', value: !replay.looping })}
        className={cn(replay.looping && 'border-primary/50 text-primary')}
      >
        <Repeat aria-hidden="true" />
        Loop
      </Button>

      {replay.file && (
        <span className="truncate font-mono text-xs text-muted-foreground" title="The recording being played">
          {replay.file}
        </span>
      )}
    </section>
  )
}
