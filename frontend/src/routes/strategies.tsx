import { useEffect, useMemo, useRef, type ReactNode } from 'react';
import { Link, useLocation, useParams } from 'react-router-dom';
import { ArrowLeft, Minus, Plus } from 'lucide-react';
import { Badge } from '@/components/ui/badge';
import {
  Collapsible,
  CollapsibleTrigger,
  CollapsibleContent,
} from '@/components/ui/collapsible';
import { More } from '@/components/ui/more';
import { cn } from '@/lib/utils';
import { botDescription } from '@/lib/bot-names';
import { useDocumentTitle } from '@/hooks/use-document-title';
import { getStrategyDescriptions } from '@/hooks/use-wasm';
import { useWasmContext } from '@/contexts/wasm-context';
import type {
  StrategyDescription,
  DecisionLogic,
  DecisionNode,
  PriorityRule,
  CommonConcept,
} from '@/types';

/** Each bot for people who never heard of a strategy. What it exactly does comes from the engine, further down. */
const PLAIN: Record<string, { how: string; good: string; bad: string }> = {
  Random: { how: 'Plays without thinking. Every choice is pure luck.', good: 'Nobody can guess its next move.', bad: 'Keeps a 12 as happily as a -2.' },
  Greedy: { how: 'Takes a card when it is lower than one of its own, and leaves it when not.', good: 'Never makes its own cards worse.', bad: 'Does not look at anyone else, and seldom plans for three of a kind.' },
  Gambler: { how: 'Always draws from the deck and hopes for the best.', good: 'Can have a very lucky round.', bad: 'Can have a very unlucky one, too.' },
  Rusher: { how: 'Turns its cards over as fast as it can to end the round early.', good: 'Catches slow players with high cards.', bad: 'Often goes out without the lowest score, and then counts double.' },
  Defensive: { how: 'Improves its own cards, but never gives the next player a card they can use.', good: 'Annoying to sit behind.', bad: 'Sometimes keeps a card only so that you do not get it.' },
  Clearer: { how: 'Collects three of a kind, even with high cards.', good: 'Makes whole columns disappear.', bad: 'Is left with high cards when the third one never comes.' },
  Mimic: { how: 'Watches who is ahead and copies what they do.', good: 'Learns from good players.', bad: 'Copies bad ones just as well.' },
  Saboteur: { how: 'Makes sure that you never find a good card on the discard pile.', good: 'Slows down the next player.', bad: 'Pays for it with its own cards.' },
  Survivor: { how: 'Plays boldly while its total is low, and carefully when it gets close to 100.', good: 'Hard to push out of a long game.', bad: 'Being careful late seldom wins back a bad start.' },
  Statistician: { how: 'Remembers every card it saw and works out the best move.', good: 'One of the strongest bots.', bad: 'Only thinks about the next move, not about a whole plan.' },
  Genetic: { how: 'Learned the game by playing against copies of itself, and kept what worked. It no longer changes.', good: 'Finds moves that nobody taught it.', bad: 'Nobody can say exactly why it does something.' },
  Grandmaster: { how: 'Learned to weigh discards, columns and the risk of finishing too early through self-play.', good: 'Scored 81% against Statistician in two-player tests.', bad: 'Ignores the cumulative score. Available for two players only.' },
};

// --- Decision Logic Renderers ---

function SimpleLogic({ text }: { text: string }) {
  return (
    <p className="italic text-muted-foreground text-sm pl-2 border-l-2 border-muted">
      {text}
    </p>
  );
}

function PriorityRuleItem({
  rule,
  index,
}: {
  rule: PriorityRule;
  index: number;
}) {
  const content = (
    <div className="flex gap-2 items-start">
      <Badge
        variant="outline"
        className="shrink-0 mt-0.5 size-5 justify-center rounded-full p-0 text-sm font-semibold"
      >
        {index + 1}
      </Badge>
      <div className="min-w-0">
        <span className="font-medium text-sm">{rule.condition}</span>
        <span className="text-muted-foreground text-sm"> → </span>
        <span className="text-sm">{rule.action}</span>
      </div>
    </div>
  );

  if (!rule.detail) {
    return <li className="py-1">{content}</li>;
  }

  return (
    <li className="py-1">
      <Collapsible>
        <CollapsibleTrigger className="group min-h-11 w-full cursor-pointer text-left">
          <div className="flex items-start gap-1">
            <div className="min-w-0 flex-1">{content}</div>
            <span className="text-muted-foreground text-sm shrink-0 mt-1 group-data-[state=open]:rotate-90 transition-transform">
              ▸
            </span>
          </div>
        </CollapsibleTrigger>
        <CollapsibleContent>
          <p className="text-sm text-muted-foreground mt-1 ml-7">
            {rule.detail}
          </p>
        </CollapsibleContent>
      </Collapsible>
    </li>
  );
}

function PriorityListLogic({ rules }: { rules: PriorityRule[] }) {
  return (
    <ol className="space-y-0.5 list-none p-0">
      {rules.map((rule, i) => (
        <PriorityRuleItem key={i} rule={rule} index={i} />
      ))}
    </ol>
  );
}

function DecisionTreeLogic({ node, depth = 0 }: { node: DecisionNode; depth?: number }) {
  if (node.type === 'Action') {
    return (
      <div className="flex items-start gap-2">
        <span className="text-primary font-medium text-sm shrink-0">→</span>
        <div className="min-w-0">
          <span className="text-sm">{node.action}</span>
          {node.detail && (
            <Collapsible>
              <CollapsibleTrigger className="ml-1 min-h-11 min-w-11 cursor-pointer text-sm text-muted-foreground underline underline-offset-4">
                Why?
              </CollapsibleTrigger>
              <CollapsibleContent>
                <p className="text-sm text-muted-foreground mt-1">
                  {node.detail}
                </p>
              </CollapsibleContent>
            </Collapsible>
          )}
        </div>
      </div>
    );
  }

  if (node.type === 'PriorityList') {
    return <PriorityListLogic rules={node.rules} />;
  }

  // Condition node
  return (
    <div className={cn('space-y-1', depth > 0 && 'border-l-2 pl-2 sm:ml-4 sm:pl-3 border-border')}>
      <div className="flex items-start gap-2">
        <Badge variant="outline" className="shrink-0 mt-0.5 text-sm px-1.5 py-0">
          If
        </Badge>
        <span className="text-sm font-medium">{node.test}</span>
      </div>
      <div className="border-l-2 pl-2 sm:ml-4 sm:pl-3 border-good space-y-1">
        <span className="text-sm font-semibold text-good">
          Yes
        </span>
        <DecisionTreeLogic node={node.if_true} depth={depth + 1} />
      </div>
      <div className="border-l-2 pl-2 sm:ml-4 sm:pl-3 border-destructive space-y-1">
        <span className="text-sm font-semibold text-destructive">
          No
        </span>
        <DecisionTreeLogic node={node.if_false} depth={depth + 1} />
      </div>
    </div>
  );
}

function LogicRenderer({ logic }: { logic: DecisionLogic }) {
  switch (logic.type) {
    case 'Simple':
      return <SimpleLogic text={logic.text} />;
    case 'PriorityList':
      return <PriorityListLogic rules={logic.rules} />;
    case 'DecisionTree':
      return <DecisionTreeLogic node={logic.root} />;
  }
}

const PHASE_LABELS: Record<string, string> = {
  InitialFlips: 'The first two cards',
  ChooseDraw: 'Which pile to draw from',
  DeckDrawAction: 'With a card from the deck',
  DiscardDrawPlacement: 'With a card from the discard pile',
};

function Point({ good = false, children }: { good?: boolean; children: ReactNode }) {
  const Icon = good ? Plus : Minus;
  return (
    <li className="flex gap-2">
      <Icon className={cn('mt-1 size-5 shrink-0', good ? 'text-good' : 'text-destructive')} role="img" aria-label={good ? 'Good:' : 'Not so good:'} />
      <span>{children}</span>
    </li>
  );
}

function StrategyDetail({ strategy, concepts }: { strategy: StrategyDescription; concepts: CommonConcept[] }) {
  const plain = PLAIN[strategy.name];
  const used = useMemo(
    () => strategy.concepts.flatMap(({ id, used_for }) => {
      const concept = concepts.find((c) => c.id === id);
      return concept ? [{ ...concept, used_for }] : [];
    }),
    [strategy.concepts, concepts],
  );

  return (
    <article className="max-w-2xl space-y-4">
      <h1 className="text-4xl sm:text-5xl">{strategy.name}</h1>
      <p className="text-lg">{plain?.how ?? strategy.summary}</p>
      <ul className="space-y-2">
        {plain ? (
          <>
            <Point good>{plain.good}</Point>
            <Point>{plain.bad}</Point>
          </>
        ) : (
          <>
            {strategy.strengths.map((text) => <Point key={text} good>{text}</Point>)}
            {strategy.weaknesses.map((text) => <Point key={text}>{text}</Point>)}
          </>
        )}
      </ul>

      <More label="Exactly how it decides">
        {plain && <p>{strategy.summary}</p>}
        {strategy.phases.map((phase) => (
          <section key={phase.phase} className="space-y-2">
            <h2 className="text-2xl">{PHASE_LABELS[phase.phase] ?? phase.label}</h2>
            <LogicRenderer logic={phase.logic} />
          </section>
        ))}
        {used.length > 0 && (
          <section className="space-y-2">
            <h2 className="text-2xl">Words used here</h2>
            <ul className="space-y-2">
              {used.map(({ id, label, used_for }) => (
                <li key={id}>
                  <a href={`#concept-${id}`} className="link inline-flex min-h-11 items-center font-semibold">{label}</a>: {used_for}
                </li>
              ))}
            </ul>
          </section>
        )}
      </More>
    </article>
  );
}

function CommonConcepts({ concepts }: { concepts: CommonConcept[] }) {
  // A link to one of them opens the list first.
  const { hash } = useLocation();
  const box = useRef<HTMLDivElement>(null);
  useEffect(() => {
    const target = hash ? box.current?.querySelector(`[id="${CSS.escape(hash.slice(1))}"]`) : null;
    const details = target?.closest('details');
    if (!details) return;
    details.open = true;
    target!.scrollIntoView();
  }, [hash]);
  return (
    <div ref={box} className="max-w-2xl">
    <More label="Ideas that several bots use">
      <h2 id="common-concepts" className="scroll-mt-4 text-3xl">How bots think</h2>
      <dl className="space-y-4">
        {concepts.map((concept) => (
          <div key={concept.id} id={`concept-${concept.id}`} className="scroll-mt-4">
            <dt className="text-lg font-bold">{concept.label}</dt>
            <dd className="space-y-2">
              <p>{concept.description}</p>
              {concept.formula && <code className="block rounded bg-muted px-3 py-2 font-mono text-sm">{concept.formula}</code>}
            </dd>
          </div>
        ))}
      </dl>
    </More>
    </div>
  );
}

/** `/rules/strategies` for all of them, and `/rules/strategies/:strategyName` for one. */
export default function StrategiesRoute() {
  const { strategyName } = useParams();
  // The descriptions come from the engine.
  const { ready } = useWasmContext();
  const data = useMemo(() => (ready ? getStrategyDescriptions() : null), [ready]);
  const one = data?.strategies.find(({ name }) => name === strategyName);
  useDocumentTitle(one ? `${one.name}, a bot` : 'The bots');

  if (!data) return <p role="status">Waking up the bots…</p>;

  if (one) {
    return (
      <div className="space-y-8">
        <div className="space-y-2">
          <Link to="/rules/strategies" className="link inline-flex min-h-11 items-center gap-1">
            <ArrowLeft className="size-5" aria-hidden /> All bots
          </Link>
          <StrategyDetail strategy={one} concepts={data.common_concepts} />
        </div>
        <CommonConcepts concepts={data.common_concepts} />
      </div>
    );
  }

  return (
    <div className="space-y-8">
      <div className="max-w-2xl space-y-2">
        <h1 className="text-4xl sm:text-5xl">The bots</h1>
        <p className="text-lg">
          The computer can play in {data.strategies.length} ways. Choose one under “More options” when you start a game,
          or <Link to="/simulator" className="link">let them play each other</Link>.
        </p>
      </div>
      <ul className="grid gap-3 sm:grid-cols-2 lg:grid-cols-3">
        {data.strategies.map(({ name, summary }) => (
          <li key={name}>
            <Link to={`/rules/strategies/${name}`} className="group block h-full rounded-lg border bg-card p-4 hover:bg-accent">
              <span className="block font-display text-2xl leading-none font-black underline-offset-4 group-hover:underline">{name}</span>
              <span className="mt-1.5 block">{PLAIN[name]?.how ?? botDescription(name) ?? summary}</span>
            </Link>
          </li>
        ))}
      </ul>
      <CommonConcepts concepts={data.common_concepts} />
    </div>
  );
}
