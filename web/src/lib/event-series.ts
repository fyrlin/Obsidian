// SPDX-License-Identifier: Apache-2.0

import type { EventKind } from '@/lib/api'

/**
 * The event kinds as chart series, in stacking order (bottom first). The
 * colours are the validated colour-blind-safe categorical slots 1–3.
 */
export const SERIES: { kind: EventKind; label: string; color: string }[] = [
  { kind: 'exec', label: 'Programs started', color: 'var(--chart-1)' },
  { kind: 'fork', label: 'Processes created', color: 'var(--chart-2)' },
  { kind: 'exit', label: 'Processes exited', color: 'var(--chart-3)' },
]
