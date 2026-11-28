// SPDX-License-Identifier: Apache-2.0

import { describe, expect, it } from 'vitest'

import { makeProcess } from '@/test/live'

import { EXIT_FADE_MS, ancestry, buildTableRows, buildTreeRows, commandLine, exitLabel, matches } from './process-tree'

const NOW = 100_000

//  systemd(1)
//  ├─ sshd(10)
//  │  └─ zsh(20)            exited parent of a live child
//  │     └─ vim(30)
//  └─ cron(11)
//     └─ backup(40)         exited long ago
const systemd = makeProcess({ pid: 1, name: 'systemd', user: 'root', startedAt: 1 })
const sshd = makeProcess({ pid: 10, name: 'sshd', parentId: systemd.id, user: 'root', startedAt: 2 })
const cron = makeProcess({ pid: 11, name: 'cron', parentId: systemd.id, user: 'root', startedAt: 3 })
const zsh = makeProcess({
  pid: 20,
  name: 'zsh',
  parentId: sshd.id,
  startedAt: 4,
  exit: { at: NOW - 60_000, code: 0, signal: null },
})
const vim = makeProcess({ pid: 30, name: 'vim', parentId: zsh.id, args: ['vim', 'notes.md'], startedAt: 5 })
const backup = makeProcess({
  pid: 40,
  name: 'backup',
  parentId: cron.id,
  startedAt: 6,
  exit: { at: NOW - 60_000, code: 1, signal: null },
})
const all = [vim, backup, systemd, zsh, cron, sshd]

const names = (rows: { process: { name: string } }[]) => rows.map((r) => r.process.name)
const tree = (options: Partial<Parameters<typeof buildTreeRows>[1]> = {}) =>
  buildTreeRows(all, { showExited: false, query: '', isCollapsed: () => false, now: NOW, ...options })

describe('buildTreeRows', () => {
  it('lists processes depth-first with their depth', () => {
    const rows = tree({ showExited: true })
    expect(names(rows)).toEqual(['systemd', 'sshd', 'zsh', 'vim', 'cron', 'backup'])
    expect(rows.map((r) => r.depth)).toEqual([0, 1, 2, 3, 1, 2])
  })

  it('hides exited processes, but keeps an exited parent of a running child', () => {
    expect(names(tree())).toEqual(['systemd', 'sshd', 'zsh', 'vim', 'cron'])
    expect(tree().find((r) => r.process.name === 'cron')?.hasChildren).toBe(false)
  })

  it('keeps a just-exited process visible while it fades', () => {
    const recent = makeProcess({ pid: 50, name: 'ls', exit: { at: NOW - EXIT_FADE_MS / 2, code: 0, signal: null } })
    const rows = buildTreeRows([recent], { showExited: false, query: '', isCollapsed: () => false, now: NOW })
    expect(names(rows)).toEqual(['ls'])
  })

  it('collapses branches and counts what is hidden', () => {
    const rows = tree({ isCollapsed: (p) => p.id === sshd.id })
    expect(names(rows)).toEqual(['systemd', 'sshd', 'cron'])
    expect(rows[1]).toMatchObject({ collapsed: true, hiddenCount: 2, hasChildren: true })
  })

  it('shows matches with their ancestors when searching, ignoring collapse', () => {
    const rows = tree({ query: 'notes', isCollapsed: () => true })
    expect(names(rows)).toEqual(['systemd', 'sshd', 'zsh', 'vim'])
  })

  it('treats processes with an unknown parent as roots', () => {
    const orphan = makeProcess({ pid: 99, name: 'orphan', parentId: 123_456 })
    const rows = buildTreeRows([orphan], { showExited: false, query: '', isCollapsed: () => false, now: NOW })
    expect(rows).toMatchObject([{ depth: 0 }])
  })
})

describe('buildTableRows', () => {
  it('filters and sorts', () => {
    const options = { showExited: true, query: '', sort: 'name' as const, descending: false, now: NOW }
    expect(names(buildTableRows(all, options).map((process) => ({ process })))).toEqual([
      'backup',
      'cron',
      'sshd',
      'systemd',
      'vim',
      'zsh',
    ])
    const byPid = buildTableRows(all, { ...options, sort: 'pid', descending: true, query: 'root' })
    expect(byPid.map((p) => p.pid)).toEqual([11, 10, 1])
  })
})

describe('helpers', () => {
  it('formats command lines and exits', () => {
    expect(commandLine(vim)).toBe('vim notes.md')
    expect(commandLine(makeProcess({ pid: 3, name: 'kworker/0:1', kernelThread: true }))).toBe('[kworker/0:1]')
    expect(commandLine(makeProcess({ pid: 3, args: ['cc', '-O2'], argsTruncated: true }))).toBe('cc -O2 …')
    expect(exitLabel(backup)).toBe('code 1')
    expect(exitLabel(makeProcess({ pid: 3, exit: { at: 1, code: null, signal: 9 } }))).toBe('signal 9')
    expect(exitLabel(vim)).toBeNull()
  })

  it('matches name, exact PID, user and command', () => {
    expect(matches(vim, 'VIM')).toBe(true)
    expect(matches(vim, '30')).toBe(true)
    expect(matches(vim, '3')).toBe(false)
    expect(matches(systemd, 'root')).toBe(true)
    expect(matches(vim, 'notes')).toBe(true)
    expect(matches(vim, '   ')).toBe(true)
  })

  it('walks the ancestry oldest first', () => {
    const byId = new Map(all.map((p) => [p.id, p]))
    expect(ancestry(vim, byId).map((p) => p.name)).toEqual(['systemd', 'sshd', 'zsh'])
  })
})
