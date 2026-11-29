// SPDX-License-Identifier: Apache-2.0

import { FileUp, FolderOpen, X } from 'lucide-react'
import { useRef, useState } from 'react'

import { Button } from '@/components/ui/button'
import { useSource } from '@/hooks/use-source'
import { useStatus } from '@/hooks/use-status'

/** Top-bar button: pick a replay file from this computer and view it. */
export function OpenReplayButton() {
  const { source, openFile, showOpenedFile } = useSource()
  const status = useStatus()
  const input = useRef<HTMLInputElement>(null)
  const [error, setError] = useState<string | null>(null)
  const [busy, setBusy] = useState(false)

  if (source === 'file') return null
  const alreadyOpen = status.data?.openedFile

  const onPick = async (file: File | undefined) => {
    if (!file) return
    setBusy(true)
    setError(null)
    try {
      await openFile(file)
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err))
    } finally {
      setBusy(false)
      if (input.current) input.current.value = ''
    }
  }

  return (
    <div className="relative flex items-center gap-2">
      {alreadyOpen && (
        <Button variant="ghost" size="sm" onClick={() => showOpenedFile(alreadyOpen)} title={`View ${alreadyOpen} again`}>
          <FolderOpen aria-hidden="true" />
          <span className="hidden md:inline">View open replay</span>
        </Button>
      )}
      <Button variant="outline" size="sm" disabled={busy} onClick={() => input.current?.click()}>
        <FileUp aria-hidden="true" />
        <span className="hidden sm:inline">{busy ? 'Opening…' : 'Open replay file'}</span>
      </Button>
      <input
        ref={input}
        type="file"
        accept=".jsonl,application/x-ndjson"
        aria-label="Replay file"
        className="hidden"
        onChange={(e) => void onPick(e.target.files?.[0])}
      />
      {error && (
        <div
          role="alert"
          className="absolute top-full right-0 z-20 mt-2 flex w-80 items-start gap-2 rounded-lg border border-destructive/40 bg-popover p-3 text-sm shadow-lg"
        >
          <span className="flex-1">Couldn’t open that file: {error}</span>
          <Button variant="ghost" size="icon-sm" aria-label="Dismiss" onClick={() => setError(null)}>
            <X aria-hidden="true" />
          </Button>
        </div>
      )}
    </div>
  )
}

/** Shown while viewing a replay file: says so, and leads back to live data. */
export function ReplayFileBanner() {
  const { source, fileName, backToMain } = useSource()
  if (source !== 'file') return null
  return (
    <div
      role="status"
      className="flex flex-wrap items-center gap-x-3 gap-y-1 border-b border-primary/30 bg-primary/10 px-4 py-2 text-sm md:px-6"
    >
      <span>
        Viewing replay file <span className="font-mono">{fileName}</span>.{' '}
        <span className="text-muted-foreground">Your machine is still being watched in the background.</span>
      </span>
      <span className="flex-1" />
      <Button size="sm" onClick={() => void backToMain()}>
        Back to live
      </Button>
    </div>
  )
}
