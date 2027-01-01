import { useEffect, useState, type ReactNode } from 'react';
import { Link } from 'react-router-dom';
import { Button } from '@/components/ui/button';
import { Demo, tableOf, type Outcome } from '@/components/rules/demo';
import { RoundScorecard } from '@/components/round-scorecard';
import SkyjoCard from '@/components/skyjo-card';
import { showing } from '@/components/table/view';
import { useDocumentTitle } from '@/hooks/use-document-title';
import type { RoundRecord } from '@/hooks/use-interactive-game';
import { cn } from '@/lib/utils';
import type { CardValue } from '@/types';

/** Other pages and games link to these. */
const sections = [
  { id: 'overview', label: 'The idea' },
  { id: 'setup', label: 'First cards' },
  { id: 'turns', label: 'Your turn' },
  { id: 'columns', label: 'Three of a kind' },
  { id: 'going-out', label: 'Ending a round' },
  { id: 'scoring', label: 'Points' },
  { id: 'cards', label: 'The cards' },
  { id: 'strategy-guide', label: 'Tips' },
];

function TableOfContents() {
  const [active, setActive] = useState('overview');

  useEffect(() => {
    function updateActive() {
      const viewportHeight = window.innerHeight;
      // Target line: 25% from top of viewport
      const targetLine = viewportHeight * 0.25;
      // At the bottom of the page, use the last section that's visible
      const atBottom = window.innerHeight + window.scrollY >= document.body.scrollHeight - 50;

      let bestId = sections[0].id;

      for (const { id } of sections) {
        const el = document.getElementById(id);
        if (!el) continue;
        const rect = el.getBoundingClientRect();
        // Section is on screen or above the target line
        if (rect.top <= targetLine + 10) {
          bestId = id;
        }
      }

      // At the very bottom, pick the last section that's on screen
      if (atBottom) {
        for (let i = sections.length - 1; i >= 0; i--) {
          const el = document.getElementById(sections[i].id);
          if (!el) continue;
          const rect = el.getBoundingClientRect();
          if (rect.top < viewportHeight) {
            bestId = sections[i].id;
            break;
          }
        }
      }

      setActive(bestId);
    }

    updateActive();
    window.addEventListener('scroll', updateActive, { passive: true });
    window.addEventListener('resize', updateActive, { passive: true });
    return () => {
      window.removeEventListener('scroll', updateActive);
      window.removeEventListener('resize', updateActive);
    };
  }, []);

  return (
    <nav aria-label="On this page" className="sticky top-0 lg:top-8 z-10 bg-background py-2 lg:py-0 shrink-0 border-b lg:border-b-0 -mx-4 px-4 lg:mx-0 lg:px-0 lg:self-start">
      {/* Horizontal scrollable nav on small/medium screens, vertical sidebar on large */}
      <ul className="flex lg:flex-col gap-1 text-sm overflow-x-auto lg:w-48">
        {sections.map(({ id, label }) => (
          <li key={id} className="shrink-0">
            <a
              href={`#${id}`}
              className={cn(
                'flex min-h-11 items-center rounded-md px-3 whitespace-nowrap',
                active === id
                  ? 'bg-accent font-semibold text-accent-foreground underline decoration-2 underline-offset-4'
                  : 'text-muted-foreground hover:text-foreground'
              )}
            >
              {label}
            </a>
          </li>
        ))}
      </ul>
    </nav>
  );
}

function Section({ id, title, children }: { id: string; title: string; children: ReactNode }) {
  return (
    <section id={id} className="scroll-mt-16 space-y-3 lg:scroll-mt-8">
      <h2 className="text-3xl">{title}</h2>
      {children}
    </section>
  );
}

const SETUP = tableOf(Array<'Hidden'>(12).fill('Hidden'), { step: 'first-cards', left: 2, deck: 125, discard: { top: 6, size: 1 } });
const SETUP_UNDER: CardValue[] = [3, 7, -1, 11, 0, 5, 8, 2, 12, -2, 4, 9];

const TURN = tableOf([3, 'Hidden', 'Hidden', 'Hidden', 11, 'Hidden', 8, 'Hidden', 'Hidden', 'Hidden', 'Hidden', -1], { discard: { top: 4, size: 12 } });
const TWOS = Array<CardValue>(12).fill(2);
const tellTurn = ({ kind, card, old }: Outcome) =>
  kind === 'flipped'
    ? `You discarded the ${old} and turned over a ${card}. Your turn is over.`
    : `The ${card} is yours and the ${old} goes to the discard pile. Your turn is over.`;

const COLUMN = tableOf([3, 'Hidden', -1, 5, 5, 'Hidden', 8, 'Hidden', 'Hidden', 'Hidden', 4, 'Hidden'], { step: 'place-drawn', held: 5, deck: 86 });
const ONES = Array<CardValue>(12).fill(1);

const OUT = tableOf([1, 0, 3, -1, 2, 2, 4, 'Hidden', 0, 1, 3, -2], { discard: { top: 10, size: 31 }, deck: 52 });
const tellOut = ({ view }: Outcome) => {
  const points = showing(view.boards[0]);
  return view.boards[0].includes('Hidden')
    ? 'One card is still face down, so the round goes on.'
    : `All your cards are face up: you are out with ${points}. The others have one more turn. If anyone then has ${points} or less, yours count double: ${points * 2}.`;
};

const EXAMPLE: RoundRecord[] = [
  { roundNumber: 0, roundScores: [14, 31], rawRoundScores: [14, 31], cumulativeScores: [14, 31], goingOutPlayer: 0 },
  { roundNumber: 1, roundScores: [36, 9], rawRoundScores: [18, 9], cumulativeScores: [50, 40], goingOutPlayer: 0 },
  { roundNumber: 2, roundScores: [-2, 62], rawRoundScores: [-2, 62], cumulativeScores: [48, 102], goingOutPlayer: 0 },
];

/** How many of each card there are. */
const DECK: [CardValue, number][] = [
  [-2, 5], [-1, 10], [0, 15],
  ...Array.from({ length: 12 }, (_, i): [CardValue, number] => [(i + 1) as CardValue, 10]),
];

export default function RulesRoute() {
  useDocumentTitle('Rules');
  return (
    <>
      <h1 className="mb-4 text-4xl sm:text-5xl">How to play Skyjo</h1>
      <div className="flex flex-col gap-4 lg:flex-row lg:gap-8">
        <TableOfContents />
        <div className="max-w-2xl min-w-0 flex-1 space-y-10 text-lg leading-relaxed">
          <Section id="overview" title="The idea">
            <p>
              Everyone has twelve cards, most of them face down. Turn by turn you swap high cards for low ones. Cards
              count what they show, and the <b>lowest total wins</b>.
            </p>
            <p>Skyjo is for 2 to 8 people. You can try every step below, with the same cards and piles as in a game.</p>
            <Button size="lg" asChild><Link to="/play/local">Play now</Link></Button>
          </Section>

          <Section id="setup" title="First cards">
            <p>
              Your cards lie in four columns of three. Everyone turns over <b>two cards</b> of their choice. In the
              first round, whoever shows the most points starts. After that, whoever ended the last round does.
            </p>
            <Demo
              label="Try it: the first two cards"
              start={SETUP}
              drawn={0}
              under={SETUP_UNDER}
              ask={({ left }) => (left === 2 ? 'Tap two of your cards to turn them over.' : 'Now tap one more.')}
              tell={({ view }) => `You show ${showing(view.boards[0])} points. The highest starts.`}
            />
          </Section>

          <Section id="turns" title="Your turn">
            <p>Choose one of two piles:</p>
            <ul className="ml-6 list-disc space-y-2">
              <li>
                <b>The deck.</b> Look at the card. Keep it in place of any of your cards, or discard it and turn over
                one of your face-down cards instead.
              </li>
              <li>
                <b>The discard pile.</b> You see what you get, and it has to replace one of your cards.
              </li>
            </ul>
            <p>The card you replace goes to the discard pile, even if it was face down.</p>
            <Demo
              label="Try it: a turn"
              start={TURN}
              drawn={5}
              under={TWOS}
              ask={({ step, held, discard }, flipping) => (step === 'draw'
                ? `Draw from the deck, or take the ${discard.top}.`
                : step === 'place-taken'
                  ? `Tap a card to replace with the ${held}, or undo to put it back.`
                  : flipping ? 'Tap a face-down card to turn it over.' : `Tap a card to replace, or discard the ${held}.`)}
              tell={tellTurn}
            />
            <p>
              A card from the discard pile can go back with <b>Undo</b>, because everyone saw it already. A card from
              the deck cannot. When the deck is empty, the discard pile is shuffled and becomes the new deck.
            </p>
          </Section>

          <Section id="columns" title="Three of a kind">
            <p>
              Three equal cards in a column, all face up, <b>leave the game</b> and count nothing. That is good with high
              cards, and not with negative ones. It also happens when the last cards are turned over at the end of a round.
            </p>
            <Demo
              label="Try it: three of a kind"
              start={COLUMN}
              drawn={5}
              under={ONES}
              ask={(_, flipping) => (flipping
                ? 'Tap a face-down card to turn it over.'
                : 'You drew a 5, and the second column has two already. Tap the face-down card there.')}
              tell={({ cleared }) => (cleared === null
                ? 'You may do that, but the column is not complete. Try again.'
                : `Three ${cleared}s: the column is cleared, and its ${cleared * 3} points are gone.`)}
            />
          </Section>

          <Section id="going-out" title="Ending a round">
            <p>
              When all your cards are face up, you are out. Everyone else has <b>one more turn</b>, then all cards are
              turned over and counted.
            </p>
            <p>
              Be careful: whoever goes out needs the lowest score of the round <b>alone</b>. Otherwise their points count
              double, also in a tie. Zero and negative points are never doubled.
            </p>
            <Demo
              label="Try it: going out"
              start={OUT}
              drawn={3}
              under={ONES}
              ask={({ step, held }, flipping) => (step === 'draw'
                ? 'One card is still face down. Draw one from the deck.'
                : flipping ? 'Tap the face-down card to turn it over.' : `Tap the face-down card to go out with the ${held}, or discard it and turn that card over.`)}
              tell={tellOut}
            />
          </Section>

          <Section id="scoring" title="Points">
            <p>
              After each round your points are added to your total. Once someone has <b>100 or more</b>, the game is over
              and the lowest total wins. Several people can share the win.
            </p>
            <p>An example with two people. In round 2 Ann went out with 18, but Ben had only 9, so hers counted double.</p>
            <RoundScorecard roundHistory={EXAMPLE} playerNames={['Ann', 'Ben']} currentCumulativeScores={[48, 102]} />
          </Section>

          <Section id="cards" title="The cards">
            <p>There are 150 cards, from -2 to 12. This is how many there are of each:</p>
            <ul className="grid grid-cols-[repeat(auto-fill,minmax(3.25rem,1fr))] gap-3">
              {DECK.map(([value, count]) => (
                <li key={value} className="grid justify-items-center gap-1">
                  <SkyjoCard slot={{ Revealed: value }} size="sm" />
                  <span className="text-base text-muted-foreground">{count}×</span>
                </li>
              ))}
            </ul>
          </Section>

          <Section id="strategy-guide" title="Tips">
            <ul className="ml-6 list-disc space-y-2">
              <li>Take low cards when you see them, and replace your highest cards first.</li>
              <li>Collect equal cards in a column. Three 12s together count nothing instead of 36.</li>
              <li>See what the others show. If all the cards you need are gone, give up on that column.</li>
              <li>Look at what the next player needs before you discard it.</li>
              <li>Only go out when you think that nobody has less than you.</li>
            </ul>
            <p><Link to="/rules/strategies" className="link inline-flex min-h-11 items-center">See how each of the bots plays</Link></p>
          </Section>
        </div>
      </div>
    </>
  );
}
