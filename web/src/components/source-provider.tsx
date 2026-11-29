// SPDX-License-Identifier: Apache-2.0

import { useQueryClient } from '@tanstack/react-query'
import { type ReactNode, useState } from 'react'

import { LiveProvider } from '@/components/live-provider'
import { type DataSource, closeReplayFile, openReplayFile, setDataSource } from '@/lib/api'
import type { LiveStore } from '@/lib/live-store'
import { SourceContext } from '@/lib/source-context'

/**
 * Decides which data the whole app shows. Switching source drops all cached
 * data and opens a fresh live connection, so nothing from one source leaks
 * into the other.
 */
export function SourceProvider({ children, store }: { children: ReactNode; store?: LiveStore }) {
  const queryClient = useQueryClient()
  const [source, setSource] = useState<DataSource>('main')
  const [fileName, setFileName] = useState<string | null>(null)

  const switchTo = (next: DataSource, name: string | null) => {
    setDataSource(next)
    queryClient.clear()
    setSource(next)
    setFileName(name)
  }

  const controls = {
    source,
    fileName,
    openFile: async (file: File) => {
      await openReplayFile(file)
      switchTo('file', file.name)
    },
    backToMain: async (close = true) => {
      switchTo('main', null)
      if (close) await closeReplayFile()
    },
    showOpenedFile: (name: string) => switchTo('file', name),
  }

  return (
    <SourceContext value={controls}>
      {/* A new key means a new live connection for the new source. */}
      <LiveProvider key={source + (fileName ?? '')} store={source === 'main' ? store : undefined}>
        {children}
      </LiveProvider>
    </SourceContext>
  )
}
