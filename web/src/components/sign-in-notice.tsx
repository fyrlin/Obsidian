// SPDX-License-Identifier: Apache-2.0

import { ShieldAlert } from 'lucide-react'
import { Link } from 'react-router'

import { Button } from '@/components/ui/button'
import { useLive, useLiveStore } from '@/hooks/use-live'
import { formatTime } from '@/lib/format'
import { shortAgent } from '@/lib/user-agent'

/** Says when another browser signs in, so an unexpected sign-in doesn't go unnoticed. */
export function SignInNotice() {
  const { signIns } = useLive()
  const store = useLiveStore()
  const latest = signIns.at(-1)
  if (!latest) return null
  return (
    <div role="alert" className="flex flex-wrap items-center gap-x-3 gap-y-1 border-b border-warning/40 bg-warning/10 px-4 py-2 text-sm md:px-6">
      <ShieldAlert aria-hidden="true" className="size-4 text-warning" />
      <span>
        {signIns.length === 1 ? 'A new browser signed in' : `${signIns.length} new sign-ins`} at {formatTime(latest.at).slice(0, 8)}
        {latest.userAgent && <span className="text-muted-foreground"> ({shortAgent(latest.userAgent)})</span>}. Not you?{' '}
        <Link to="/settings" className="underline">Review sessions</Link>
      </span>
      <span className="flex-1" />
      <Button variant="ghost" size="sm" onClick={() => store.dismissSignIns()}>
        Dismiss
      </Button>
    </div>
  )
}
