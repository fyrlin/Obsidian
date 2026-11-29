// SPDX-License-Identifier: Apache-2.0

import { createContext } from 'react'

import type { DataSource } from '@/lib/api'

export interface SourceControls {
  source: DataSource
  /** The opened file's name, when showing one. */
  fileName: string | null
  /** Uploads a replay file and switches the app to it. */
  openFile: (file: File) => Promise<void>
  /** Switches back to the main session (closing the file by default). */
  backToMain: (close?: boolean) => Promise<void>
  /** Switches to the file that's already open on the server. */
  showOpenedFile: (name: string) => void
}

export const SourceContext = createContext<SourceControls | null>(null)
