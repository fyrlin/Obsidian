// SPDX-License-Identifier: Apache-2.0

import { act, cleanup, fireEvent, screen, waitFor } from '@testing-library/react'
import { afterEach, describe, expect, it, vi } from 'vitest'

import type { ReplayCommand, ReplayState, Status } from '@/lib/api'
import { stubFetch } from '@/test/fetch'
import { fakeLive } from '@/test/live'
import { renderApp } from '@/test/render'

afterEach(() => {
  cleanup()
  vi.unstubAllGlobals()
})

function setup(mode: Status['mode']) {
  let state: ReplayState = {
    file: 'demo.jsonl',
    positionMs: 12_000,
    durationMs: 56_000,
    playing: true,
    speed: 1,
    looping: false,
  }
  const commands: ReplayCommand[] = []
  stubFetch({
    '/api/status': () => ({ version: '0', mode, detail: null, probes: [], eventsTotal: 0, running: 0, dropped: null, history: { enabled: true, note: null }, openedFile: null }),
    '/api/replay': (_url, init) => {
      if (init?.method === 'POST') {
        const command = JSON.parse(String(init.body)) as ReplayCommand
        commands.push(command)
        if (command.action === 'pause') state = { ...state, playing: false }
        if (command.action === 'loop') state = { ...state, looping: command.value }
      }
      return state
    },
  })
  return { commands }
}

async function open() {
  const live = fakeLive()
  renderApp('/', live.store)
  await act(async () => live.socket().send({ type: 'hello', seq: 0 }))
}

describe('ReplayPlayer', () => {
  it('controls a replay', async () => {
    const { commands } = setup('replay')
    await open()
    expect(await screen.findByRole('region', { name: 'Replay controls' })).toBeDefined()
    expect(screen.getByText('0:12')).toBeDefined()
    expect(screen.getByText('0:56')).toBeDefined()

    fireEvent.click(screen.getByRole('button', { name: 'Pause replay' }))
    await screen.findByRole('button', { name: 'Play replay' })

    fireEvent.change(screen.getByRole('combobox', { name: 'Speed' }), { target: { value: 'max' } })
    fireEvent.click(screen.getByRole('button', { name: 'Loop' }))

    const slider = screen.getByRole('slider', { name: 'Replay position' })
    fireEvent.change(slider, { target: { value: '30000' } })
    fireEvent.pointerUp(slider)

    await waitFor(() => expect(commands).toHaveLength(4))
    expect(commands).toEqual([
      { action: 'pause' },
      { action: 'speed', value: 'max' },
      { action: 'loop', value: true },
      { action: 'seek', positionMs: 30_000 },
    ])
  })

  it('is hidden when watching live', async () => {
    setup('live')
    await open()
    await screen.findByText('Recording')
    expect(screen.queryByRole('region', { name: 'Replay controls' })).toBeNull()
  })
})
