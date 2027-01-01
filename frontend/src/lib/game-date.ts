/**
 * When a saved game was played. For other people's games the server gives only
 * the day, as midnight UTC, which would be the day before in the Americas.
 */
export function formatGameDate(
  game: { created_at: string; yours?: boolean },
  options: Intl.DateTimeFormatOptions = {},
): string {
  const date = new Date(game.created_at);
  const day = { month: 'short', day: 'numeric', year: 'numeric', ...options } as const;
  return date.toLocaleDateString(
    undefined,
    game.yours ? { ...day, hour: '2-digit', minute: '2-digit' } : { ...day, timeZone: 'UTC' },
  );
}
