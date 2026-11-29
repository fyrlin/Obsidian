// SPDX-License-Identifier: Apache-2.0

import {
  Activity,
  ArrowLeftRight,
  Gem,
  GitBranch,
  LayoutGrid,
  List,
  type LucideIcon,
  Search,
  ShieldCheck,
  SlidersHorizontal,
  TriangleAlert,
} from 'lucide-react'
import { NavLink, Outlet } from 'react-router'

import { ConnectionBanner } from '@/components/connection-banner'
import { RecordingIndicator } from '@/components/recording-indicator'
import { OpenReplayButton, ReplayFileBanner } from '@/components/replay-file-controls'
import { ReplayPlayer } from '@/components/replay-player'
import { SignInNotice } from '@/components/sign-in-notice'
import { cn } from '@/lib/utils'

interface NavItem {
  to: string
  label: string
  icon: LucideIcon
}

const mainNav: NavItem[] = [
  { to: '/', label: 'Dashboard', icon: LayoutGrid },
  { to: '/processes', label: 'Processes', icon: GitBranch },
  { to: '/network', label: 'Network', icon: ArrowLeftRight },
  { to: '/events', label: 'Events', icon: List },
  { to: '/alerts', label: 'Alerts', icon: TriangleAlert },
  { to: '/rules', label: 'Rules', icon: ShieldCheck },
]

const systemNav: NavItem[] = [
  { to: '/health', label: 'Health', icon: Activity },
  { to: '/settings', label: 'Settings', icon: SlidersHorizontal },
]

/** Sidebar + top bar around every page. */
export function AppShell() {
  return (
    <div className="flex min-h-svh">
      <aside className="sticky top-0 flex h-svh w-16 shrink-0 flex-col gap-0.5 border-r border-sidebar-border bg-sidebar px-2 py-4 lg:w-56 lg:px-3">
        <div className="flex items-center gap-2.5 px-2.5 pb-5">
          <Gem aria-hidden="true" className="size-5.5 shrink-0 text-sidebar-primary" strokeWidth={1.8} />
          <span className="hidden text-base font-bold tracking-wide text-foreground lg:inline">Obsidian</span>
        </div>
        <nav aria-label="Main" className="flex flex-1 flex-col gap-0.5">
          {mainNav.map((item) => (
            <SidebarLink key={item.to} item={item} />
          ))}
          <div role="separator" className="mx-1 my-3 h-px bg-sidebar-border" />
          {systemNav.map((item) => (
            <SidebarLink key={item.to} item={item} />
          ))}
        </nav>
      </aside>

      <div className="flex min-w-0 flex-1 flex-col">
        <header className="flex flex-wrap items-center gap-3 border-b border-border bg-sidebar px-4 py-3 md:px-6">
          <label htmlFor="global-search" className="sr-only">
            Search
          </label>
          <div className="flex min-h-10 max-w-xl flex-[1_1_320px] items-center gap-2 rounded-lg border border-input bg-card px-3">
            <Search aria-hidden="true" className="size-4 text-muted-foreground" />
            <input
              id="global-search"
              type="search"
              disabled
              placeholder="Search processes, IPs, domains, paths… (coming soon)"
              className="min-w-0 flex-1 bg-transparent text-sm outline-none placeholder:text-muted-foreground disabled:cursor-not-allowed"
            />
          </div>
          <div className="flex-1" />
          <OpenReplayButton />
          <RecordingIndicator />
        </header>
        <ConnectionBanner />
        <SignInNotice />
        <ReplayFileBanner />
        <ReplayPlayer />
        <main className="flex flex-1 flex-col gap-5 p-4 md:p-6">
          <Outlet />
        </main>
      </div>
    </div>
  )
}

function SidebarLink({ item }: { item: NavItem }) {
  const Icon = item.icon
  return (
    <NavLink
      to={item.to}
      end={item.to === '/'}
      title={item.label}
      className={({ isActive }) =>
        cn(
          'flex min-h-11 items-center gap-2.5 rounded-lg px-2.5 text-sm text-sidebar-foreground transition-colors',
          'hover:bg-sidebar-accent/70 hover:text-sidebar-accent-foreground',
          'focus-visible:ring-2 focus-visible:ring-sidebar-ring focus-visible:outline-none',
          isActive && 'bg-sidebar-accent text-sidebar-accent-foreground',
        )
      }
    >
      <Icon aria-hidden="true" className="size-[18px] shrink-0" strokeWidth={1.8} />
      <span className="sr-only lg:not-sr-only">{item.label}</span>
    </NavLink>
  )
}
