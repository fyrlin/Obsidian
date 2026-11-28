// SPDX-License-Identifier: Apache-2.0

import { Link } from 'react-router'

export function NotFoundPage() {
  return (
    <>
      <h1 className="text-[22px] font-semibold">Page not found</h1>
      <p className="text-sm text-muted-foreground">
        This page doesn't exist.{' '}
        <Link to="/" className="text-primary underline-offset-4 hover:underline">
          Go to the dashboard
        </Link>
      </p>
    </>
  )
}
