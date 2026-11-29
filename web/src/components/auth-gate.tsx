// SPDX-License-Identifier: Apache-2.0

import { useQuery } from '@tanstack/react-query'
import { Gem, LoaderCircle } from 'lucide-react'
import { type ReactNode, useEffect, useRef, useState } from 'react'

import { ApiError, fetchSession, signIn } from '@/lib/api'
import { SESSION_QUERY } from '@/lib/session-query'

/**
 * Shows the app only to a signed-in browser. `/login#code=…` (the link from
 * `obsidian run` or `sudo obsidian login`) signs in first.
 */
export function AuthGate({ children }: { children: ReactNode }) {
  if (window.location.pathname === '/login') return <LoginPage />
  return <RequireSession>{children}</RequireSession>
}

function RequireSession({ children }: { children: ReactNode }) {
  const session = useQuery({
    queryKey: SESSION_QUERY,
    queryFn: ({ signal }) => fetchSession(signal),
    retry: (failures, error) => !(error instanceof ApiError && error.status === 401) && failures < 3,
    staleTime: 60_000,
  })
  if (session.isSuccess) return children
  if (session.isPending) return <Centered><LoaderCircle aria-label="Loading" className="size-6 animate-spin text-muted-foreground" /></Centered>
  if (session.error instanceof ApiError && session.error.status === 401) return <SignedOut />
  return (
    <Centered>
      <h1 className="text-xl font-semibold">Obsidian isn’t reachable</h1>
      <p className="text-sm text-muted-foreground">Is it running? Start it with <Code>sudo obsidian run</Code>, or check the service with <Code>obsidian status</Code>.</p>
    </Centered>
  )
}

/** Redeems the one-time code from the link, then opens the app. */
function LoginPage() {
  // The code is after the `#`, so it never reached a server log or a referrer.
  const [code] = useState(() => new URLSearchParams(window.location.hash.slice(1)).get('code'))
  const [error, setError] = useState<string | null>(
    code ? null : 'This page needs the full link, including the part after #code=.',
  )
  // A code works once; never send it twice (React runs effects twice in development).
  const sent = useRef(false)
  useEffect(() => {
    // Remove the code from the address bar and history right away.
    window.history.replaceState(null, '', '/login')
    if (!code || sent.current) return
    sent.current = true
    signIn(code)
      .then(() => window.location.replace('/'))
      .catch((err: unknown) => setError(err instanceof Error ? err.message : String(err)))
  }, [code])

  if (!error) {
    return (
      <Centered>
        <LoaderCircle aria-hidden="true" className="size-6 animate-spin text-muted-foreground" />
        <p className="text-sm text-muted-foreground">Signing in…</p>
      </Centered>
    )
  }
  return (
    <Centered>
      <h1 className="text-xl font-semibold">That link didn’t work</h1>
      <p className="text-sm text-destructive">{error}</p>
      <HowToSignIn />
    </Centered>
  )
}

function SignedOut() {
  return (
    <Centered>
      <h1 className="text-xl font-semibold">Sign in to Obsidian</h1>
      <p className="text-sm text-muted-foreground">Obsidian shows everything running on this machine, so it needs proof you’re an administrator.</p>
      <HowToSignIn />
    </Centered>
  )
}

function HowToSignIn() {
  return (
    <div className="mt-2 w-full rounded-xl border border-border bg-card p-4 text-left text-sm">
      <p>Get a one-time login link by running this in a terminal:</p>
      <pre className="mt-2 rounded-lg bg-muted px-3 py-2 font-mono text-[13px]">sudo obsidian login</pre>
      <p className="mt-3 text-muted-foreground">
        If you started Obsidian yourself with <Code>obsidian run</Code>, the link is printed in that terminal (restart it for a new one).
      </p>
    </div>
  )
}

function Code({ children }: { children: ReactNode }) {
  return <code className="rounded bg-muted px-1 font-mono text-[13px]">{children}</code>
}

function Centered({ children }: { children: ReactNode }) {
  return (
    <main className="mx-auto flex min-h-svh max-w-md flex-col items-center justify-center gap-3 px-4 text-center">
      <Gem aria-hidden="true" className="mb-2 size-8 text-primary" strokeWidth={1.6} />
      {children}
    </main>
  )
}
