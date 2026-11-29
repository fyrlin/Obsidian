// SPDX-License-Identifier: Apache-2.0

import { use } from 'react'

import { type SourceControls, SourceContext } from '@/lib/source-context'

/** Which data the app shows, and how to switch. */
export function useSource(): SourceControls {
  const controls = use(SourceContext)
  if (!controls) throw new Error('useSource must be used inside <SourceProvider>')
  return controls
}
