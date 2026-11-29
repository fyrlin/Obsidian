// SPDX-License-Identifier: Apache-2.0

/** The Events page, filtered to one process and (optionally) its lifetime. */
export function eventsLink(pid: number, from?: number | null, to?: number | null): string {
  const params = new URLSearchParams({ pid: String(pid) })
  if (from && to) {
    params.set('from', String(from))
    params.set('to', String(to))
  }
  return `/events?${params}`
}
