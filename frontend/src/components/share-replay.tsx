import { useEffect, useState } from 'react';
import { Share2 } from 'lucide-react';
import { replayLink, type ReplayLink } from '@danteb/accounts-client/replay-share';
import { Button } from '@/components/ui/button';
import { useSharedAccount } from '@/lib/shared-accounts';
import { cn } from '@/lib/utils';

/** How long to wait before asking again whether a game can be shared. */
const RETRY_MS = 10_000;

const loadDialog = () => import('@danteb/accounts-client/share-dialog');

/** Turns a finished online game into a link anyone can open. Nothing for people who cannot share it. */
export function ShareReplay({ localRef, className }: { localRef: string; className?: string }) {
  const { account, getGameToken } = useSharedAccount();
  const accountId = account?.id;
  /** `null`: not shared. `undefined`: cannot be, or not known yet. */
  const [link, setLink] = useState<ReplayLink | undefined>();
  const [tries, setTries] = useState(0);

  useEffect(() => {
    setLink(undefined);
    if (!accountId) return;
    let current = true;
    let timer: ReturnType<typeof setTimeout> | undefined;
    getGameToken()
      .then((token) => replayLink({ game: 'skyjo', localRef, token }))
      .then(
        (found) => {
          if (!current) return;
          setLink(found);
          // Ready before the tap. If this fails, the tap tries again.
          if (found !== undefined) loadDialog().catch(() => {});
        },
        // Without an answer there is no telling whether the button would work.
        () => {
          if (current) timer = setTimeout(() => setTries((n) => n + 1), RETRY_MS);
        },
      );
    return () => {
      current = false;
      clearTimeout(timer);
    };
  }, [localRef, accountId, tries]);

  if (link === undefined) return null;

  const open = async (opener: HTMLElement) => {
    const { openShareDialog } = await loadDialog();
    await openShareDialog({
      game: 'skyjo',
      localRef,
      title: 'Skyjo replay',
      getToken: getGameToken,
      link,
      guest: account?.kind === 'guest',
      onChange: setLink,
      opener,
    });
  };
  return (
    <Button
      variant="outline"
      className={cn('h-11', className)}
      onClick={(e) => {
        open(e.currentTarget).catch(() => {});
      }}
    >
      <Share2 aria-hidden /> Share replay
    </Button>
  );
}
