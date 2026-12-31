import { BotBadge } from '@/components/bot-badge';
import { splitStandIn, type SeatBot } from '@/lib/bot-names';
import { cn } from '@/lib/utils';

/** A player's name, followed by a badge when a bot plays the seat. */
export function SeatName({
  name,
  bot,
  live = false,
  generation,
  className,
}: {
  name: string;
  bot?: SeatBot | null;
  /** An online room, where someone who left can still take their seat back. */
  live?: boolean;
  /** Generation of the server's Genetic model, where it is known. */
  generation?: number;
  className?: string;
}) {
  if (!bot) return <span className={cn('min-w-0 break-words', className)}>{name}</span>;

  const seat = splitStandIn(name);
  const standIn = bot.standIn || seat.standIn;
  return (
    <span className={cn('min-w-0 break-words', className)}>
      <span>{seat.name}</span>{' '}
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
