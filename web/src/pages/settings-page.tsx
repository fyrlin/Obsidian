// SPDX-License-Identifier: Apache-2.0

import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query'
import { LogOut } from 'lucide-react'

import { Badge } from '@/components/ui/badge'
import { Button } from '@/components/ui/button'
import { Skeleton } from '@/components/ui/skeleton'
import { fetchSessions, revokeAllSessions, revokeSession, signOut } from '@/lib/api'
import { formatDateTime } from '@/lib/format'
import { shortAgent } from '@/lib/user-agent'

/** Settings. For now: who's signed in. */
export function SettingsPage() {
  const queryClient = useQueryClient()
  const sessions = useQuery({ queryKey: ['sessions'], queryFn: ({ signal }) => fetchSessions(signal) })
  const refresh = () => queryClient.invalidateQueries({ queryKey: ['sessions'] })
  const revoke = useMutation({ mutationFn: revokeSession, onSuccess: refresh })
  // Ending your own session: reload into the sign-in screen.
  const leave = () => window.location.replace('/')
  const signOutHere = useMutation({ mutationFn: signOut, onSuccess: leave })
  const signOutEverywhere = useMutation({ mutationFn: revokeAllSessions, onSuccess: leave })

  return (
    <>
      <div>
        <h1 className="text-2xl font-semibold tracking-tight">Settings</h1>
        <p className="mt-1 text-sm text-muted-foreground">Retention, watched paths and redaction settings come in a later version.</p>
      </div>

      <section aria-labelledby="sessions" className="flex flex-col gap-3">
        <div className="flex flex-wrap items-end justify-between gap-3">
          <div>
            <h2 id="sessions" className="text-lg font-semibold">Signed-in browsers</h2>
            <p className="text-sm text-muted-foreground">
              Anyone with sudo on this machine can sign in. Remove any browser you don’t recognise.
            </p>
          </div>
          <div className="flex gap-2">
            <Button variant="outline" size="sm" onClick={() => signOutHere.mutate()}>
              <LogOut aria-hidden="true" />
              Sign out
            </Button>
            <Button variant="destructive" size="sm" onClick={() => signOutEverywhere.mutate()}>
              Sign out everywhere
            </Button>
          </div>
        </div>

        {sessions.isPending ? (
          <Skeleton className="h-24" />
        ) : sessions.error ? (
          <p className="text-sm text-destructive">Couldn’t load sessions: {sessions.error.message}</p>
        ) : (
          <ul className="divide-y divide-border rounded-xl border border-border bg-card">
            {sessions.data.map((s) => (
              <li key={s.id} className="flex flex-wrap items-center gap-x-4 gap-y-1 px-4 py-3 text-sm">
                <span className="min-w-48 font-medium">
                  {s.userAgent ? shortAgent(s.userAgent) : 'Unknown browser'}
                  {s.current && (
                    <Badge variant="secondary" className="ml-2">
                      This browser
                    </Badge>
                  )}
                </span>
                <span className="text-muted-foreground">Signed in {formatDateTime(s.created)}</span>
                <span className="text-muted-foreground">Last used {formatDateTime(s.lastUsed)}</span>
                <span className="flex-1" />
                {!s.current && (
                  <Button variant="outline" size="sm" onClick={() => revoke.mutate(s.id)} aria-label={`Sign out ${s.userAgent ? shortAgent(s.userAgent) : 'this browser'}`}>
                    Sign out
                  </Button>
                )}
              </li>
            ))}
          </ul>
        )}
      </section>
    </>
  )
}
