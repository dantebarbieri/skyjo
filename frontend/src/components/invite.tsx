import { useEffect, useRef, useState, type ComponentProps } from 'react';
import { copyLink, hasShareSheet, openShareSheet } from '@danteb/accounts-client/replay-share';
import { Check, Copy, Share } from 'lucide-react';
import { Button } from '@/components/ui/button';
import { Input } from '@/components/ui/input';
import { BASE, roomPath } from '@/lib/paths';

const CONFIRM_MS = 4000;

export const roomLink = (roomCode: string) => `${window.location.origin}${BASE}${roomPath(roomCode)}`;

/** Ways to send a room to someone else. Each one says that it worked, or shows the link to copy by hand. */
export function Invite({ roomCode }: { roomCode: string }) {
  const link = roomLink(roomCode);
  const [copied, setCopied] = useState<{ what: 'link' | 'code' } | null>(null);
  const [failed, setFailed] = useState(false);
  const field = useRef<HTMLInputElement>(null);
  useEffect(() => {
    if (!copied) return;
    const timer = setTimeout(() => setCopied(null), CONFIRM_MS);
    return () => clearTimeout(timer);
  }, [copied]);
  useEffect(() => {
    if (failed) field.current?.select();
  }, [failed]);

  const copy = async (what: 'link' | 'code') => {
    const done = await copyLink(what === 'link' ? link : roomCode);
    setFailed(!done);
    setCopied(done ? { what } : null);
  };
  const copyButton = (what: 'link' | 'code', variant: ComponentProps<typeof Button>['variant']) => (
    <Button variant={variant} className="px-2" onClick={() => void copy(what)}>
      {copied?.what === what ? <><Check aria-hidden /> Copied</> : <><Copy aria-hidden /> Copy {what}</>}
    </Button>
  );
  const sheet = hasShareSheet();

  return (
    <div className="grid gap-2">
      {sheet && (
        <Button size="lg" onClick={() => void openShareSheet(link, 'Play Skyjo with me').then((opened) => setFailed(!opened))}>
          <Share aria-hidden /> Send an invite
        </Button>
      )}
      <div className="grid grid-cols-[repeat(auto-fit,minmax(min(100%,8rem),1fr))] gap-2">
        {copyButton('code', 'outline')}
        {copyButton('link', sheet ? 'outline' : 'default')}
      </div>
      <p role="status" className="sr-only">
        {copied && (copied.what === 'link' ? 'The link is copied.' : 'The code is copied.')}
      </p>
      {failed && (
        <div role="alert" className="space-y-1 text-sm">
          <p>That did not work here. Copy the link from this field:</p>
          <Input ref={field} readOnly value={link} aria-label="Link to this room" />
        </div>
      )}
    </div>
  );
}
