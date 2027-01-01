import type { ReactNode } from 'react';
import { Link, type LinkProps } from 'react-router-dom';
import type { CardColorGroup } from '@/lib/card-styles';
import { cn } from '@/lib/utils';

const GLASS: Record<CardColorGroup | 'back', string> = {
  back: 'bg-back text-white mosaic-large',
  negative: 'bg-negative text-on-negative mosaic-large',
  zero: 'bg-zero text-on-zero mosaic-pale [--lead:rgb(255_255_255/0.75)]',
  low: 'bg-low text-on-low mosaic-large',
  mid: 'bg-mid text-on-mid mosaic-pale [--lead:rgb(255_255_255/0.75)]',
  high: 'bg-high text-on-high mosaic-large',
};

/**
 * One piece of a `.pane`: a large link in colored glass. Its corners are set where the pane is laid out.
 * The words are on a large plain facet, and the lines of the mosaic only run around it.
 */
export function PaneTile({ color, title, children, className, art, ...link }: LinkProps & {
  color: CardColorGroup | 'back';
  title: string;
  /** Decoration beside the words. */
  art?: ReactNode;
}) {
  return (
    <Link {...link} className={cn('pane-tile group', GLASS[color], className)}>
      <span className="pane-words">
        <span className="block font-display text-[1.75rem] leading-none font-black underline-offset-4 group-hover:underline">
          {title}
        </span>
        <span className="mt-1.5 block leading-snug text-pretty">{children}</span>
      </span>
      {art}
    </Link>
  );
}
