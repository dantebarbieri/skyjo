import type { ComponentProps, ReactNode } from "react"
import { CircleAlert, CircleCheck, Info, type LucideIcon } from "lucide-react"

import { cn } from "@/lib/utils"

type NoticeKind = "info" | "good" | "warning" | "problem"

const KINDS: Record<NoticeKind, { icon: LucideIcon; classes: string }> = {
  info: { icon: Info, classes: "border-input bg-card text-card-foreground" },
  good: { icon: CircleCheck, classes: "border-good bg-good-soft text-good" },
  warning: { icon: CircleAlert, classes: "border-last bg-last-soft text-last" },
  problem: { icon: CircleAlert, classes: "border-destructive bg-card text-destructive" },
}

/** A message to the player. The icon and the words say what kind it is, not only the color. */
export function Notice({ kind = "info", className, children, ...props }: ComponentProps<"div"> & {
  kind?: NoticeKind
  children: ReactNode
}) {
  const { icon: Icon, classes } = KINDS[kind]
  return (
    <div
      role={kind === "problem" ? "alert" : "status"}
      className={cn("flex items-start gap-3 rounded-lg border-2 px-4 py-3", classes, className)}
      {...props}
    >
      <Icon className="mt-0.5 size-5 shrink-0" aria-hidden />
      <div className="min-w-0 flex-1">{children}</div>
    </div>
  )
}
