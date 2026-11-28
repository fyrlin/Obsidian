// SPDX-License-Identifier: Apache-2.0

import { createContext } from 'react'

import type { LiveStore } from '@/lib/live-store'

/** The app's one live connection. Provided by `LiveProvider`. */
export const LiveContext = createContext<LiveStore | null>(null)
