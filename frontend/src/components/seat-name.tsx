import { BotBadge } from '@/components/bot-badge';
import { splitStandIn, type SeatBot } from '@/lib/bot-names';
import { cn } from '@/lib/utils';

/** A player's name, followed by a badge when a bot plays the seat. */
export function SeatName({
  name,
  bot,
  live = false,
  oneLine = false,
  generation,
  className,
}: {
  name: string;
  bot?: SeatBot | null;
  /** An online room, where someone who left can still take their seat back. */
  live?: boolean;
  /** Cuts a long name short, where a second line would push cards off the screen. */
  oneLine?: boolean;
  /** Generation of the server's Genetic model, where it is known. */
  generation?: number;
  className?: string;
}) {
  if (!bot) {
    return (
      <span className={cn('min-w-0 break-words', oneLine && 'block truncate', className)} title={oneLine ? name : undefined}>
        {name}
      </span>
    );
  }

  const seat = splitStandIn(name);
  const standIn = bot.standIn || seat.standIn;
  return (
    <span className={cn('min-w-0 break-words', oneLine && 'flex items-center gap-1', className)}>
      <span className={cn(oneLine && 'truncate')} title={oneLine ? seat.name : undefined}>{seat.name}</span>{' '}
      <BotBadge
        name={seat.name}
        strategy={bot.strategy}
        generation={generation}
        standInNote={
          standIn
            ? live
              ? `Playing for ${seat.name} while they are away.`
              : `Playing for ${seat.name}, who left.`
            : undefined
        }
      />
    </span>
  );
}
