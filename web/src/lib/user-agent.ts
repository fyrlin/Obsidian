// SPDX-License-Identifier: Apache-2.0

/** "Firefox 147 on Linux" from a User-Agent string, roughly. */
export function shortAgent(agent: string): string {
  const browser = /(Firefox|Edg|Chrome|Safari|curl)\/(\d+)/.exec(agent)
  const os = /(Linux|Windows|Mac OS X|Android|iPhone)/.exec(agent)
  if (!browser) return agent.slice(0, 40)
  const name = browser[1] === 'Edg' ? 'Edge' : browser[1]
  return `${name} ${browser[2]}${os ? ` on ${os[1].replace('Mac OS X', 'macOS')}` : ''}`
}
