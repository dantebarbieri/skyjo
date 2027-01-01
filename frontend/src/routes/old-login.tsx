import type { ReactNode } from 'react';
import { Link } from 'react-router-dom';
import { Explanation, Removed } from '@/components/removed';
import { Button } from '@/components/ui/button';
import { useSharedAccount } from '@/lib/shared-accounts';

/** `/login`, `/register`, `/setup`, `/settings` and `/admin`, from when Skyjo had accounts of its own. */
export default function OldLoginRoute({ page }: { page: ReactNode }) {
  return <Removed feature="legacy_login" page={page}><AccountMoved /></Removed>;
}

function AccountMoved() {
  const { client, account, loginUrl } = useSharedAccount();
  return (
    <Explanation
      title="One account for all games"
      actions={
        <>
          <Button size="lg" variant={client ? 'outline' : 'default'} asChild><Link to="/play">Play</Link></Button>
          {client && (
            <Button size="lg" asChild>
              {account ? <a href={client.settingsUrl()}>Account settings</a> : <a href={loginUrl()}>Sign in</a>}
            </Button>
          )}
        </>
      }
    >
      <p>Skyjo no longer has its own accounts. One account now works in every game here, and its settings are there too.</p>
      <p>You do not need one to play: a name is enough.</p>
    </Explanation>
  );
}
