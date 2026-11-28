// SPDX-License-Identifier: Apache-2.0

import type { RouteObject } from 'react-router'

import { AppShell } from '@/components/app-shell'
import { NotFoundPage } from '@/pages/not-found-page'
import { PlaceholderPage } from '@/pages/placeholder-page'
import { ProcessDetailPage } from '@/pages/process-detail-page'
import { ProcessesPage } from '@/pages/processes-page'

/** All pages of the app. */
export const routes: RouteObject[] = [
  {
    element: <AppShell />,
    children: [
      {
        index: true,
        element: (
          <PlaceholderPage
            title="Dashboard"
            description="An overview of activity, recent alerts and network use."
          />
        ),
      },
      { path: 'processes', element: <ProcessesPage /> },
      { path: 'processes/:id', element: <ProcessDetailPage /> },
      {
        path: 'network',
        element: (
          <PlaceholderPage
            title="Network"
            description="Every connection, attributed to the process that made it."
          />
        ),
      },
      {
        path: 'events',
        element: (
          <PlaceholderPage
            title="Events"
            description="The full searchable history with a zoomable timeline."
          />
        ),
      },
      {
        path: 'alerts',
        element: (
          <PlaceholderPage title="Alerts" description="Alerts raised by detection rules." />
        ),
      },
      {
        path: 'rules',
        element: (
          <PlaceholderPage
            title="Rules"
            description="Built-in and custom detection rules, with a preview against recent history."
          />
        ),
      },
      {
        path: 'health',
        element: (
          <PlaceholderPage
            title="Health"
            description="Kernel compatibility, probe status and dropped-event counters."
          />
        ),
      },
      {
        path: 'settings',
        element: (
          <PlaceholderPage
            title="Settings"
            description="Retention, watched paths, redaction, sessions and theme."
          />
        ),
      },
      {
        path: '*',
        element: <NotFoundPage />,
      },
    ],
  },
]
