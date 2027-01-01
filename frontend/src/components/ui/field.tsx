import { useId, type ReactNode } from "react"

import { cn } from "@/lib/utils"

/** A label above its control, with an optional hint below. Spread what `children` is given on the control. */
export function Field({ label, hint, className, children }: {
  label: ReactNode
  hint?: ReactNode
  className?: string
  children: (control: { id: string; "aria-describedby": string | undefined }) => ReactNode
}) {
  const id = useId()
  const hintId = `${id}-hint`
  return (
    <div className={cn("space-y-1.5", className)}>
      <label htmlFor={id} className="block font-semibold">{label}</label>
      {children({ id, "aria-describedby": hint ? hintId : undefined })}
      {hint && <p id={hintId} className="text-sm text-muted-foreground">{hint}</p>}
    </div>
  )
}
