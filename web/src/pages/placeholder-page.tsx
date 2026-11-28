// SPDX-License-Identifier: Apache-2.0

import { Badge } from '@/components/ui/badge'

interface PlaceholderPageProps {
  title: string
  description: string
}

/** Stand-in for pages that are not built yet. */
export function PlaceholderPage({ title, description }: PlaceholderPageProps) {
  return (
    <>
      <h1 className="text-[22px] font-semibold">{title}</h1>
      <section className="flex flex-col items-center gap-3 rounded-xl border bg-card px-6 py-16 text-center">
        <Badge variant="secondary">Coming soon</Badge>
        <p className="max-w-md text-sm text-muted-foreground">{description}</p>
      </section>
    </>
  )
}
