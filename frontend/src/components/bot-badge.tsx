import { useCallback, useEffect, useId, useRef, useState } from 'react';
import { badgeVariants } from '@/components/ui/badge';
import { Popover, PopoverContent, PopoverTrigger } from '@/components/ui/popover';
import { botDescription, botTypeLabel } from '@/lib/bot-names';
import { cn } from '@/lib/utils';

const HOVER_CLOSE_MS = 150;
/** A scroll this soon after a wheel or drag is the player's own. */
const USER_SCROLL_MS = 1000;

/** Closes the bubble that is open, so there is only ever one. */
let closeOpenBubble: (() => void) | null = null;

/** A small "Bot" button that opens a bubble about the bot playing a seat. */
export function BotBadge({
  name,
  strategy,
  generation,
  standInNote,
}: {
  name: string;
  strategy?: string | null;
  /** Generation of the server's Genetic model, where it is known. */
  generation?: number;
  /** Who the bot is playing for, when it took over someone's seat. */
  standInNote?: string;
}) {
  const [open, setOpen] = useState(false);
  // Opened or kept open by a click, so moving the mouse away doesn't close it.
  const pinned = useRef(false);
  // Closed under the mouse, which has to leave before hovering opens it again.
  const quiet = useRef(false);
  const hoverTimer = useRef<ReturnType<typeof setTimeout>>(undefined);
  const buttonRef = useRef<HTMLButtonElement>(null);
  const id = useId();

  const close = useCallback(() => {
    clearTimeout(hoverTimer.current);
    pinned.current = false;
    quiet.current = true;
    setOpen(false);
  }, []);

  const show = () => {
    clearTimeout(hoverTimer.current);
    if (closeOpenBubble !== close) closeOpenBubble?.();
    closeOpenBubble = close;
    setOpen(true);
  };

  const closeAfterHover = (e: React.PointerEvent) => {
    if (e.pointerType !== 'mouse' || pinned.current) return;
    clearTimeout(hoverTimer.current);
    hoverTimer.current = setTimeout(close, HOVER_CLOSE_MS);
  };

  useEffect(() => () => {
    clearTimeout(hoverTimer.current);
    if (closeOpenBubble === close) closeOpenBubble = null;
  }, [close]);

  // Close when the player scrolls or the badge leaves the screen. The page also
  // scrolls by itself to the active board, which alone shouldn't close it.
  useEffect(() => {
    if (!open || !buttonRef.current) return;
    let lastGesture = -Infinity;
    const onGesture = () => { lastGesture = performance.now(); };
    const onScroll = () => {
      if (performance.now() - lastGesture < USER_SCROLL_MS) close();
    };
    const observer = new IntersectionObserver(([entry]) => {
      if (!entry.isIntersecting) close();
    });
    observer.observe(buttonRef.current);
    window.addEventListener('wheel', onGesture, { passive: true });
    window.addEventListener('touchmove', onGesture, { passive: true });
    window.addEventListener('scroll', onScroll, { capture: true, passive: true });
    return () => {
      observer.disconnect();
      window.removeEventListener('wheel', onGesture);
      window.removeEventListener('touchmove', onGesture);
      window.removeEventListener('scroll', onScroll, { capture: true });
    };
  }, [open, close]);

  const label = strategy ? botTypeLabel(strategy, generation) : null;
  const description = strategy ? botDescription(strategy) : null;

  return (
    <Popover open={open} onOpenChange={(next) => { if (!next) close(); }}>
      <PopoverTrigger
        ref={buttonRef}
        type="button"
        aria-label={label ? `${name} is a bot: ${label}` : `${name} is a bot`}
        aria-describedby={open ? id : undefined}
        onClick={(e) => {
          e.preventDefault();
          if (open && pinned.current) {
            close();
          } else {
            show();
            pinned.current = true;
          }
        }}
        onPointerEnter={(e) => {
          quiet.current = false;
          if (e.pointerType === 'mouse') clearTimeout(hoverTimer.current);
        }}
        onPointerMove={(e) => {
          // The page can scroll or change under a mouse that isn't moving.
          if (e.pointerType === 'mouse' && !open && !quiet.current && (e.movementX || e.movementY)) show();
        }}
        onPointerLeave={closeAfterHover}
        className={cn(
          badgeVariants({ variant: 'secondary' }),
          'relative z-10 min-w-8 cursor-pointer touch-manipulation overflow-visible border-border px-1.5 py-0 align-middle text-[10px] leading-4 select-none',
          'any-pointer-coarse:after:absolute any-pointer-coarse:after:top-1/2 any-pointer-coarse:after:left-1/2 any-pointer-coarse:after:size-11 any-pointer-coarse:after:-translate-1/2',
        )}
      >
        Bot
      </PopoverTrigger>
      <PopoverContent
        side="bottom"
        aria-label={`About ${name}`}
        onOpenAutoFocus={(e) => e.preventDefault()}
        onCloseAutoFocus={(e) => e.preventDefault()}
        onPointerEnter={() => clearTimeout(hoverTimer.current)}
        onPointerLeave={closeAfterHover}
      >
        <div id={id} className="space-y-0.5 text-left text-xs font-normal whitespace-normal">
          <p className="text-sm font-semibold">{label ?? 'Bot'}</p>
          {description && <p>{description}</p>}
          {standInNote && <p>{standInNote}</p>}
        </div>
      </PopoverContent>
    </Popover>
  );
}
