import { Link } from 'react-router-dom';
import { PaneTile } from '@/components/pane';
import SkyjoCard from '@/components/skyjo-card';
import { ValueScale } from '@/components/value-scale';
import { useDocumentTitle } from '@/hooks/use-document-title';
import { savedGameSummary } from '@/hooks/use-interactive-game';
import { loadOnlineSession } from '@/lib/online-session';
import type { Slot } from '@/types';
import { useState } from 'react';

/** A board halfway through a round, row by row. */
const BOARD: Slot[] = [
  { Revealed: 4 }, { Hidden: 0 }, { Revealed: -2 }, { Hidden: 0 },
  { Hidden: 0 }, { Revealed: 7 }, { Hidden: 0 }, { Revealed: 12 },
  { Revealed: 4 }, { Hidden: 0 }, { Hidden: 0 }, { Revealed: 0 },
];

export default function HomeRoute() {
  useDocumentTitle();
  const [game] = useState(savedGameSummary);
  const [room] = useState(() => loadOnlineSession()?.room_code);

  return (
    <div className="mx-auto max-w-5xl space-y-6 sm:space-y-8">
      <div className="max-w-2xl">
        <h1 className="text-[2.75rem] sm:text-6xl">Trade high cards for low ones</h1>
        <p className="mt-2 text-lg leading-snug">
          Skyjo is a card game for 2 to 8 people. Lowest score wins.
        </p>
      </div>

      <div className="@container">
      <nav aria-label="Start here" className="pane home-pane">
        {game && (
          <PaneTile to="/play/local" state={{ resume: true }} color="mid" title="Continue your game" data-tile="continue">
            Round {game.round} with {game.others}
          </PaneTile>
        )}
        <PaneTile
          to="/play/local"
          color="back"
          title={game ? 'New game' : 'Play now'}
          data-tile="play"
          className="flex flex-wrap items-start justify-between gap-x-4 [&>.pane-words]:grow [&>.pane-words]:basis-30 sm:max-lg:[&>.pane-words]:grow-0 sm:max-lg:[&>.pane-words]:basis-auto"
          art={
            <span aria-hidden className="grid shrink-0 grid-cols-4 gap-1 [zoom:.88] max-[22rem]:hidden sm:[zoom:1] lg:gap-2">
              {BOARD.map((slot, i) => <SkyjoCard key={i} slot={slot} size="sm" />)}
            </span>
          }
        >
          Against the computer, or pass this device around
        </PaneTile>
        <PaneTile to="/play/online" color="negative" title={room ? `Back to room ${room}` : 'Play with friends'} data-tile="friends">
          {room ? 'Your seat is still there' : 'Everyone on their own phone. Send them a link'}
        </PaneTile>
        <PaneTile to="/rules" color="zero" title="How to play" data-tile="rules">
          Read it, then try a turn
        </PaneTile>
        <PaneTile to="/scorecard" color="low" title="Keep score" data-tile="score">
          For a game with real cards
        </PaneTile>
      </nav>
      </div>

      <ValueScale />

      <p className="text-muted-foreground">
        Curious how the computer thinks? <Link to="/rules/strategies" className="link">Meet the bots</Link> or{' '}
        <Link to="/simulator" className="link">let them play each other</Link>.
      </p>
    </div>
  );
}
