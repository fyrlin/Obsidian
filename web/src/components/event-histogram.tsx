// SPDX-License-Identifier: Apache-2.0

import { type PointerEvent, useEffect, useRef, useState } from 'react'

import type { Histogram } from '@/lib/api'
import { SERIES } from '@/lib/event-series'
import { formatTime } from '@/lib/format'


const HEIGHT = 140
const PLOT_TOP = 8
const AXIS_HEIGHT = 22
const PLOT_HEIGHT = HEIGHT - PLOT_TOP - AXIS_HEIGHT
const GAP = 2
const MAX_BAR = 24
/** Drags shorter than this are clicks, not selections. */
const MIN_DRAG_PX = 4

/** Width of an element, kept up to date. */
function useWidth<T extends HTMLElement>() {
  const ref = useRef<T>(null)
  const [width, setWidth] = useState(0)
  useEffect(() => {
    const element = ref.current
    if (!element) return
    setWidth(element.clientWidth)
    if (typeof ResizeObserver === 'undefined') return
    const observer = new ResizeObserver(() => setWidth(element.clientWidth))
    observer.observe(element)
    return () => observer.disconnect()
  }, [])
  return [ref, width] as const
}

/** A round upper bound for the y axis: 1, 2, 5, 10, 20, 50… */
function niceMax(value: number): number {
  if (value <= 0) return 1
  const magnitude = 10 ** Math.floor(Math.log10(value))
  return ([1, 2, 5, 10].find((step) => step * magnitude >= value) ?? 10) * magnitude
}

function tickLabel(ms: number, spanMs: number): string {
  const d = new Date(ms)
  if (spanMs > 2 * 24 * 3600_000) return d.toLocaleDateString(undefined, { day: 'numeric', month: 'short' })
  return formatTime(ms).slice(0, spanMs > 3600_000 ? 5 : 8)
}

interface Props {
  histogram: Histogram
  /** Called with a time range when the user drags across the chart. */
  onSelect: (from: number, to: number) => void
}

/** Event counts over time as stacked columns. Drag across it to zoom in. */
export function EventHistogram({ histogram, onSelect }: Props) {
  const [containerRef, width] = useWidth<HTMLDivElement>()
  const [hover, setHover] = useState<number | null>(null)
  const [drag, setDrag] = useState<{ start: number; end: number } | null>(null)

  const { buckets, from, to } = histogram
  const count = buckets.length
  const totals = buckets.map((b) => b.fork + b.exec + b.exit)
  const yMax = niceMax(Math.max(0, ...totals))
  const band = count > 0 ? width / count : 0
  const barWidth = Math.max(1, Math.min(MAX_BAR, band - GAP))
  const sums = Object.fromEntries(SERIES.map((s) => [s.kind, buckets.reduce((n, b) => n + b[s.kind], 0)]))

  const xToIndex = (x: number) => Math.min(count - 1, Math.max(0, Math.floor(x / band)))
  const xToTime = (x: number) => from + (Math.min(Math.max(x, 0), width) / width) * (to - from)
  const localX = (event: PointerEvent) => event.clientX - event.currentTarget.getBoundingClientRect().left

  const onPointerDown = (event: PointerEvent<SVGSVGElement>) => {
    event.currentTarget.setPointerCapture(event.pointerId)
    const x = localX(event)
    setDrag({ start: x, end: x })
  }
  const onPointerMove = (event: PointerEvent<SVGSVGElement>) => {
    const x = localX(event)
    setHover(xToIndex(x))
    if (drag) setDrag({ ...drag, end: x })
  }
  const onPointerUp = () => {
    if (drag && Math.abs(drag.end - drag.start) >= MIN_DRAG_PX) {
      const [a, b] = [drag.start, drag.end].sort((p, q) => p - q)
      onSelect(Math.floor(xToTime(a)), Math.ceil(xToTime(b)))
    }
    setDrag(null)
  }

  const ticks = Array.from({ length: 5 }, (_, i) => i / 4)
  const hovered = hover !== null ? buckets[hover] : undefined
  const total = totals.reduce((a, b) => a + b, 0)

  return (
    <figure className="flex flex-col gap-2">
      <figcaption className="flex flex-wrap items-center gap-x-4 gap-y-1 text-xs text-muted-foreground">
        {SERIES.map((s) => (
          <span key={s.kind} className="inline-flex items-center gap-1.5">
            <span aria-hidden="true" className="size-2.5 rounded-[3px]" style={{ background: s.color }} />
            {s.label}
            <span className="font-mono text-foreground tabular-nums">{sums[s.kind].toLocaleString()}</span>
          </span>
        ))}
        <span className="ml-auto">Drag across the chart to zoom in</span>
      </figcaption>

      <div ref={containerRef} className="relative">
        {width > 0 && (
          <svg
            width={width}
            height={HEIGHT}
            role="img"
            aria-label={`${total.toLocaleString()} events between ${tickLabel(from, to - from)} and ${tickLabel(to, to - from)}. The list below has every event.`}
            className="cursor-crosshair touch-none select-none"
            onPointerDown={onPointerDown}
            onPointerMove={onPointerMove}
            onPointerUp={onPointerUp}
            onPointerLeave={() => setHover(null)}
          >
            {/* Recessive grid: baseline, middle, top. */}
            {[0, 0.5, 1].map((f) => (
              <line
                key={f}
                x1={0}
                x2={width}
                y1={PLOT_TOP + PLOT_HEIGHT * (1 - f) + 0.5}
                y2={PLOT_TOP + PLOT_HEIGHT * (1 - f) + 0.5}
                stroke="var(--border)"
                strokeWidth={1}
              />
            ))}
            <text x={4} y={PLOT_TOP + 10} className="fill-muted-foreground text-[10px]">
              {yMax.toLocaleString()}
            </text>

            {hover !== null && (
              <rect x={hover * band} y={PLOT_TOP} width={band} height={PLOT_HEIGHT} fill="var(--muted)" />
            )}

            {buckets.map((bucket, i) => {
              let y = PLOT_TOP + PLOT_HEIGHT
              const x = i * band + (band - barWidth) / 2
              const segments = SERIES.filter((s) => bucket[s.kind] > 0)
              return segments.map((s, j) => {
                const h = (bucket[s.kind] / yMax) * PLOT_HEIGHT
                y -= h
                const top = j === segments.length - 1
                // A 2px gap in the surface colour separates stacked segments.
                const drawn = Math.max(1, h - (j > 0 ? GAP : 0))
                const radius = top ? Math.min(4, barWidth / 2, drawn) : 0
                return (
                  <path
                    key={`${i}-${s.kind}`}
                    fill={s.color}
                    d={roundedTop(x, y, barWidth, drawn, radius)}
                  />
                )
              })
            })}

            {drag && Math.abs(drag.end - drag.start) >= MIN_DRAG_PX && (
              <rect
                x={Math.min(drag.start, drag.end)}
                y={PLOT_TOP}
                width={Math.abs(drag.end - drag.start)}
                height={PLOT_HEIGHT}
                fill="var(--primary)"
                fillOpacity={0.15}
                stroke="var(--primary)"
                strokeWidth={1}
              />
            )}

            {ticks.map((f) => (
              <text
                key={f}
                x={f * width}
                y={HEIGHT - 6}
                textAnchor={f === 0 ? 'start' : f === 1 ? 'end' : 'middle'}
                className="fill-muted-foreground font-mono text-[10px]"
              >
                {tickLabel(from + f * (to - from), to - from)}
              </text>
            ))}
          </svg>
        )}

        {hovered && hover !== null && !drag && (
          <div
            role="tooltip"
            className="pointer-events-none absolute top-0 z-10 min-w-40 rounded-lg border border-border bg-popover px-3 py-2 text-xs shadow-md"
            style={{
              left: Math.min(Math.max(0, hover * band + band / 2 - 80), Math.max(0, width - 168)),
            }}
          >
            <p className="mb-1 font-mono text-muted-foreground">
              {formatTime(hovered.start)} – {formatTime(hovered.start + histogram.bucketMs)}
            </p>
            {SERIES.map((s) => (
              <p key={s.kind} className="flex items-center gap-1.5">
                <span aria-hidden="true" className="size-2 rounded-[2px]" style={{ background: s.color }} />
                {s.label}
                <span className="ml-auto pl-3 font-mono tabular-nums">{hovered[s.kind]}</span>
              </p>
            ))}
          </div>
        )}
      </div>
    </figure>
  )
}

/** A bar with rounded top corners and a square bottom. */
function roundedTop(x: number, y: number, w: number, h: number, r: number): string {
  if (r <= 0) return `M${x},${y}h${w}v${h}h${-w}Z`
  return `M${x},${y + h}V${y + r}Q${x},${y} ${x + r},${y}H${x + w - r}Q${x + w},${y} ${x + w},${y + r}V${y + h}Z`
}
