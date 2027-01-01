import { getCardColorGroup, type CardColorGroup } from '@/lib/card-styles';
import { cn } from '@/lib/utils';
import type { CardValue } from '@/types';

const VALUES = [-2, -1, 0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12] as CardValue[];

const GLASS: Record<CardColorGroup, string> = {
  negative: 'bg-negative text-on-negative',
  zero: 'bg-zero text-on-zero',
  low: 'bg-low text-on-low',
  mid: 'bg-mid text-on-mid',
  high: 'bg-high text-on-high',
};

/** Every value a card can have, from the best to the worst, in its own color. */
export function ValueScale({ className }: { className?: string }) {
  return (
    <figure className={className}>
      <div role="img" aria-label="Cards go from minus 2, the best, to 12, the worst." className="flex gap-[3px]">
        {VALUES.map((value, i) => (
          <span
            key={value}
            className={cn(
              'grid h-11 min-w-0 flex-1 place-items-center font-display text-[clamp(15px,4.4vw,24px)] font-black',
              GLASS[getCardColorGroup(value)],
              i % 2
                ? '[clip-path:polygon(0_0,100%_9%,100%_100%,0_91%)]'
                : '[clip-path:polygon(0_9%,100%_0,100%_91%,0_100%)]',
            )}
          >
            {value < 0 ? `−${-value}` : value}
          </span>
        ))}
      </div>
      <figcaption aria-hidden className="mt-1 flex justify-between gap-4 text-sm text-muted-foreground">
        <span>Best</span>
        <span>Worst</span>
      </figcaption>
    </figure>
  );
}
