import { useEffect, useState, type ReactNode } from 'react';
import { Link, useParams } from 'react-router-dom';
import { hideFromSearch } from '@danteb/accounts-client/replay-share';
import { Button } from '@/components/ui/button';
import { useDocumentTitle } from '@/hooks/use-document-title';
import { loadShared, sharedDataUrl, type SharedLoad } from '@/lib/replay-bundle';
import { ReplayViewer } from '@/routes/replay';

/** `/shared/:token`: a finished game someone made public. Needs no account and asks for none. */
export default function SharedReplayRoute() {
  const { token = '' } = useParams();
  const [state, setState] = useState<SharedLoad | { status: 'loading' }>({ status: 'loading' });
  const [tries, setTries] = useState(0);
  useDocumentTitle('Shared replay');
  useEffect(hideFromSearch, []);
  useEffect(() => {
    let current = true;
    setState({ status: 'loading' });
    void loadShared(token).then((next) => current && setState(next));
    return () => {
      current = false;
    };
  }, [token, tries]);

  const data = (
    <a href={sharedDataUrl(token)} rel="nofollow" className="underline underline-offset-4">
      this game as data (JSON)
    </a>
  );
  switch (state.status) {
    case 'loading':
      return <Message title="Shared replay"><p role="status">Loading…</p></Message>;
    case 'stopped':
      return (
        <Message title="This link does not work any more" done>
          <p role="alert">
            The person who shared this replay may have stopped sharing it, or part of the link is missing. Ask them for
            a new link.
          </p>
        </Message>
      );
    case 'unsupported':
      return (
        <Message title="This replay cannot be played here" done>
          <p role="alert">
            This replay was recorded by another version of the game. The link itself is fine.
            {state.data && <> You can still open {data}.</>}
          </p>
        </Message>
      );
    case 'failed':
      return (
        <Message title="Shared replay" done retry={() => setTries((n) => n + 1)}>
          <p role="alert">
            {state.busy
              ? 'Too many tries. Please wait a few minutes.'
              : 'The replay did not load. Check your connection and try again.'}
          </p>
        </Message>
      );
    case 'ok':
      return (
        <main className="mx-auto max-w-5xl space-y-2">
          <div className="space-y-2 sm:px-4">
            <h1 className="text-2xl font-bold wrap-anywhere">
              A game shared by {state.bundle.header.seats[state.bundle.shared_by]?.display_name}
            </h1>
            <p className="max-w-prose text-muted-foreground">
              Step through it one move at a time. Names of other people are hidden.
            </p>
          </div>
          <ReplayViewer key={token} bundle={state.bundle} first={0} />
          <p className="text-sm text-muted-foreground sm:px-4">For programs: {data}.</p>
        </main>
      );
  }
}

function Message({ title, done, retry, children }: {
  title: string;
  /** Nothing more is coming, so offer a way on. */
  done?: boolean;
  retry?: () => void;
  children: ReactNode;
}) {
  return (
    <main className="mx-auto max-w-lg space-y-4">
      <h1 className="text-2xl font-bold">{title}</h1>
      {children}
      {done && (
        <div className="flex flex-wrap gap-2">
          {retry && <Button className="h-11" onClick={retry}>Try again</Button>}
          <Button className="h-11" variant="outline" asChild>
            <Link to="/">See the game</Link>
          </Button>
        </div>
      )}
    </main>
  );
}
