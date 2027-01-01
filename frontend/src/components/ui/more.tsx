import type { ReactNode } from "react"
import { ChevronRight } from "lucide-react"

import { cn } from "@/lib/utils"

/** What most people never need, behind one line. */
export function More({ label = "More options", className, children }: {
  label?: string
  className?: string
  children: ReactNode
}) {
  return (
    <details className={cn("group/more rounded-lg border bg-card", className)}>
      <summary className="flex min-h-11 cursor-pointer list-none items-center gap-2 rounded-lg px-4 py-2 font-semibold hover:bg-accent [&::-webkit-details-marker]:hidden">
        <ChevronRight className="size-5 shrink-0 group-open/more:rotate-90" aria-hidden />
        {label}
      </summary>
      <div className="space-y-4 border-t p-4">{children}</div>
    </details>
  )
}
