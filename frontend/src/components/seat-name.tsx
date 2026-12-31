import { nameHasStrategy } from '@/lib/bot-names';

/** A player's name, followed by the bot's type in smaller text: "Mia · Greedy". */
export function SeatName({ name, bot }: { name: string; bot?: string | null }) {
  const showBot = bot && !nameHasStrategy(name, bot);
  return (
    <span className="min-w-0 break-words">
      {name}
      {showBot && (
        <span className="text-xs font-normal text-muted-foreground">
          {' · '}
          {bot !== 'bot' && <span className="sr-only">bot, </span>}
          {bot}
        </span>
      )}
    </span>
  );
}
