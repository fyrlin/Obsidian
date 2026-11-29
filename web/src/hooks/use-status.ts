// SPDX-License-Identifier: Apache-2.0

import { useQuery } from '@tanstack/react-query'

import { useLive } from '@/hooks/use-live'
import { fetchStatus } from '@/lib/api'

/**
 * The backend's status (live or replay, history). Loaded once connected and
 * again after every reconnect, in case the backend restarted in another mode.
 */
export function useStatus() {
  const { connection } = useLive()
  return useQuery({
    queryKey: ['status', connection],
    queryFn: ({ signal }) => fetchStatus(signal),
    enabled: connection === 'live',
    staleTime: 30_000,
    refetchInterval: 30_000,
  })
}
