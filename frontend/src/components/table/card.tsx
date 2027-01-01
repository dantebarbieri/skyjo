import type { CSSProperties } from 'react';
import { FACES } from '@/components/skyjo-card';
import { getCardColorGroup } from '@/lib/card-styles';
import { cn } from '@/lib/utils';
import type { VisibleSlot } from '@/types';
import { miniHeight } from './layout';

/** A card in any size. It says nothing to a screen reader, since whatever holds it has a name. */
export function TableCard({ slot, width, at, className }: {
  slot: VisibleSlot;
  /** In pixels. */
  width: number;
  /** Where it lies, for the motion of cards. */
  at?: string;
  className?: string;
}) {
  const small = width < 26;
  const style: CSSProperties = {
    width,
    height: miniHeight(width),
    borderRadius: Math.max(2, width * 0.11),
    fontSize: Math.max(small ? 12 : 16, width * (small ? 0.72 : 0.6)),
    borderWidth: small ? 0 : width < 40 ? 2 : 3,
  };
  if (slot === 'Cleared') {
    return <span aria-hidden data-at={at} style={{ ...style, borderWidth: 1 }} className={cn('block border-dashed border-input', className)} />;
  }
  const value = slot === 'Hidden' ? null : slot.Revealed;
  const face = value === null ? 'bg-back text-white mosaic' : FACES[getCardColorGroup(value)];
  return (
    <span
      aria-hidden
      data-at={at}
      style={style}
      className={cn(
        'relative grid place-items-center overflow-hidden border-card-edge font-display leading-none font-black select-none',
        // The glass is only noise behind a number this small.
        small ? face.replace(/mosaic\S*/, '') : face,
        !small && 'shadow-[0_2px_4px_rgb(0_0_0/0.2)]',
        className,
      )}
    >
      {value === null ? width >= 44 && <span style={{ fontSize: Math.max(12, width * 0.29) }}>SKYJO</span> : value}
    </span>
  );
}
