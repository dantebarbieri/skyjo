import type { AccountsClient } from '@danteb/accounts-client';

/** Opens the dialog with the links to a hand-scored game in the history of who is signed in. */
export async function shareScorecard(client: AccountsClient, historyId: string, opener: HTMLElement) {
  const { openScorecardShareDialog } = await import('@danteb/accounts-client/scorecard-share');
  await openScorecardShareDialog({
    historyId,
    title: 'Skyjo scorecard',
    request: (path, body, method = 'GET') => client.api(path, { method, ...(body && { body: JSON.stringify(body) }) }),
    opener,
  });
}
