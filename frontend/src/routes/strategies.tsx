import { useState, useEffect, useMemo } from 'react';
import { useParams, useNavigate, Link } from 'react-router-dom';
import { Card, CardContent, CardHeader, CardTitle } from '@/components/ui/card';
import { Badge } from '@/components/ui/badge';
import {
  Collapsible,
  CollapsibleTrigger,
  CollapsibleContent,
} from '@/components/ui/collapsible';
import { Separator } from '@/components/ui/separator';
import { cn } from '@/lib/utils';
import { useDocumentTitle } from '@/hooks/use-document-title';
import { getStrategyDescriptions } from '@/hooks/use-wasm';
import { useWasmContext } from '@/contexts/wasm-context';
import { NeuralNetworkViz } from '@/components/neural-network-viz';
import type {
  StrategyDescriptionsData,
  StrategyDescription,
  DecisionLogic,
  DecisionNode,
  PriorityRule,
  CommonConcept,
} from '@/types';

const COMPLEXITY_COLORS: Record<string, string> = {
  Trivial: 'bg-muted text-muted-foreground',
  Low: 'bg-good-soft text-good',
  Medium:
    'bg-win-soft text-foreground',
  High: 'bg-destructive/5 text-destructive',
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
        className="shrink-0 mt-0.5 size-5 justify-center rounded-full p-0 text-xs font-semibold"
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
            <div className="flex-1">{content}</div>
            <span className="text-muted-foreground text-xs shrink-0 mt-1 group-data-[state=open]:rotate-90 transition-transform">
              ▸
            </span>
          </div>
        </CollapsibleTrigger>
        <CollapsibleContent>
          <p className="text-xs text-muted-foreground mt-1 ml-7">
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
        <div>
          <span className="text-sm">{node.action}</span>
          {node.detail && (
            <Collapsible>
              <CollapsibleTrigger className="ml-1 min-h-11 cursor-pointer text-xs text-muted-foreground underline underline-offset-4">
                [details]
              </CollapsibleTrigger>
              <CollapsibleContent>
                <p className="text-xs text-muted-foreground mt-1">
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
    <div className={cn('space-y-1', depth > 0 && 'ml-4 pl-3 border-l-2 border-border')}>
      <div className="flex items-start gap-2">
        <Badge variant="outline" className="shrink-0 mt-0.5 text-xs px-1.5 py-0">
          IF
        </Badge>
        <span className="text-sm font-medium">{node.test}</span>
      </div>
      <div className="ml-4 pl-3 border-l-2 border-good space-y-1">
        <span className="text-xs font-semibold text-good">
          YES
        </span>
        <DecisionTreeLogic node={node.if_true} depth={depth + 1} />
      </div>
      <div className="ml-4 pl-3 border-l-2 border-destructive space-y-1">
        <span className="text-xs font-semibold text-destructive">
          NO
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

// --- Phase Section ---

const PHASE_LABELS: Record<string, string> = {
  InitialFlips: '🂠 Initial Flips',
  ChooseDraw: 'Draw Decision',
  DeckDrawAction: 'After Drawing from Deck',
  DiscardDrawPlacement: 'After Drawing from Discard',
};

function PhaseSection({
  phase,
}: {
  phase: { phase: string; label: string; logic: DecisionLogic };
}) {
  return (
    <div className="space-y-2">
      <h3 className="text-sm font-semibold text-muted-foreground uppercase tracking-wide">
        {PHASE_LABELS[phase.phase] ?? phase.label}
      </h3>
      <LogicRenderer logic={phase.logic} />
    </div>
  );
}

// --- Strategy Detail ---

function StrategyDetail({
  strategy,
  concepts,
}: {
  strategy: StrategyDescription;
  concepts: CommonConcept[];
}) {
  const usedConcepts = useMemo(
    () =>
      strategy.concepts
        .map((ref) => {
          const concept = concepts.find((c) => c.id === ref.id);
          return concept ? { ...concept, used_for: ref.used_for } : null;
        })
        .filter(Boolean) as (CommonConcept & { used_for: string })[],
    [strategy.concepts, concepts]
  );

  return (
    <div className="space-y-6">
      {/* Header */}
      <div>
        <div className="flex items-center gap-3 mb-2">
          <h1 className="text-3xl">{strategy.name}</h1>
          <Badge className={cn('text-xs', COMPLEXITY_COLORS[strategy.complexity])}>
            {strategy.complexity}
          </Badge>
        </div>
        <p className="text-muted-foreground">{strategy.summary}</p>
      </div>

      {/* Strengths & Weaknesses */}
      <div className="grid grid-cols-1 sm:grid-cols-2 gap-4">
        <Card>
          <CardHeader className="pb-2 pt-3 px-4">
            <CardTitle className="font-sans text-lg font-bold text-good">
              Strengths
            </CardTitle>
          </CardHeader>
          <CardContent className="px-4 pb-3">
            <ul className="space-y-1">
              {strategy.strengths.map((s, i) => (
                <li key={i} className="text-sm flex gap-2">
                  <span className="text-good shrink-0">+</span>
                  {s}
                </li>
              ))}
            </ul>
          </CardContent>
        </Card>
        <Card>
          <CardHeader className="pb-2 pt-3 px-4">
            <CardTitle className="font-sans text-lg font-bold text-destructive">
              Weaknesses
            </CardTitle>
          </CardHeader>
          <CardContent className="px-4 pb-3">
            <ul className="space-y-1">
              {strategy.weaknesses.map((w, i) => (
                <li key={i} className="text-sm flex gap-2">
                  <span className="text-destructive shrink-0">−</span>
                  {w}
                </li>
              ))}
            </ul>
          </CardContent>
        </Card>
      </div>

      {/* Decision Phases / Neural Network */}
      {strategy.name === 'Genetic' ? (
        <div className="space-y-5">
          <h2 className="text-lg font-semibold">Neural Network</h2>
          <NeuralNetworkViz />
          <Separator />
          <h2 className="text-lg font-semibold">Decision Logic</h2>
          {strategy.phases.map((phase) => (
            <PhaseSection key={phase.phase} phase={phase} />
          ))}
        </div>
      ) : (
        <div className="space-y-5">
          <h2 className="text-lg font-semibold">Decision Logic</h2>
          {strategy.phases.map((phase) => (
            <PhaseSection key={phase.phase} phase={phase} />
          ))}
        </div>
      )}

      {/* Concepts Used */}
      {usedConcepts.length > 0 && (
        <div className="space-y-3">
          <h2 className="text-lg font-semibold">Concepts Used</h2>
          <div className="space-y-2">
            {usedConcepts.map((c) => (
              <div key={c.id} className="flex flex-wrap items-center gap-x-2 text-sm">
                <a
                  href={`#concept-${c.id}`}
                  className="inline-flex min-h-11 shrink-0 items-center font-medium text-primary underline underline-offset-4"
                >
                  {c.label}
                </a>
                <span className="text-muted-foreground">— {c.used_for}</span>
              </div>
            ))}
          </div>
        </div>
      )}
    </div>
  );
}

// --- Common Concepts Section ---

function CommonConceptsSection({ concepts }: { concepts: CommonConcept[] }) {
  return (
    <div className="space-y-4">
      <h2 className="text-lg font-semibold" id="common-concepts">
        Common Concepts
      </h2>
      <p className="text-sm text-muted-foreground">
        Shared techniques used by multiple strategies.
      </p>
      <div className="grid grid-cols-1 gap-3">
        {concepts.map((concept) => (
          <Card key={concept.id} id={`concept-${concept.id}`}>
            <CardHeader className="pb-2 pt-3 px-4">
              <CardTitle className="font-sans text-lg font-bold">
                {concept.label}
              </CardTitle>
            </CardHeader>
            <CardContent className="px-4 pb-3 space-y-2">
              <p className="text-sm text-muted-foreground">
                {concept.description}
              </p>
              {concept.formula && (
                <code className="block text-xs bg-muted px-3 py-2 rounded font-mono">
                  {concept.formula}
                </code>
              )}
            </CardContent>
          </Card>
        ))}
      </div>
    </div>
  );
}

// --- Strategy Nav ---

function StrategyNav({
  strategies,
  active,
  onSelect,
}: {
  strategies: StrategyDescription[];
  active: string;
  onSelect: (name: string) => void;
}) {
  return (
    <>
      {/* Desktop: vertical sidebar */}
      <nav className="hidden lg:block sticky top-20 space-y-1 min-w-44">
        <h2 className="text-xs font-semibold text-muted-foreground uppercase tracking-wide mb-2 px-2">
          Strategies
        </h2>
        {strategies.map((s) => (
          <button
            key={s.name}
            onClick={() => onSelect(s.name)}
            className={cn(
              'block min-h-10 w-full cursor-pointer rounded-md px-3 text-left',
              active === s.name
                ? 'bg-accent font-semibold text-accent-foreground'
                : 'text-muted-foreground hover:text-foreground hover:bg-muted'
            )}
          >
            <div className="flex items-center justify-between">
              {s.name}
              <Badge
                className={cn(
                  'text-xs px-1 py-0 leading-tight',
                  COMPLEXITY_COLORS[s.complexity]
                )}
              >
                {s.complexity}
              </Badge>
            </div>
          </button>
        ))}
        <Separator className="my-3" />
        <a
          href="#common-concepts"
          className="block px-3 py-1.5 text-sm text-muted-foreground hover:text-foreground hover:bg-muted rounded-md transition-colors"
        >
          Common Concepts
        </a>
      </nav>
      {/* Mobile: horizontal scrollable tabs */}
      <nav className="lg:hidden sticky top-0 z-10 bg-background flex gap-2 overflow-x-auto py-2 -mx-4 px-4 border-b">
        {strategies.map((s) => (
          <button
            key={s.name}
            onClick={() => onSelect(s.name)}
            className={cn(
              'min-h-11 shrink-0 cursor-pointer rounded-md border px-3 font-medium',
              active === s.name
                ? 'bg-primary text-primary-foreground border-primary'
                : 'bg-background text-muted-foreground border-border hover:text-foreground'
            )}
          >
            {s.name}
          </button>
        ))}
      </nav>
    </>
  );
}

// --- Main Route ---

export default function StrategiesRoute() {
  useDocumentTitle('Strategy Guide');
  const { strategyName } = useParams();
  const navigate = useNavigate();
  useWasmContext(); // ensure WASM is loaded

  const [data, setData] = useState<StrategyDescriptionsData | null>(null);
  const [active, setActive] = useState<string>('');

  useEffect(() => {
    const result = getStrategyDescriptions();
    if (result) setData(result);
  }, []);

  useEffect(() => {
    if (!data) return;
    if (strategyName && data.strategies.some((s) => s.name === strategyName)) {
      setActive(strategyName);
    } else if (!active || !data.strategies.some((s) => s.name === active)) {
      setActive(data.strategies[0]?.name ?? '');
    }
  }, [data, strategyName, active]);

  const handleSelect = (name: string) => {
    setActive(name);
    navigate(`/rules/strategies/${name}`, { replace: true });
    // On mobile, scroll to top of content
    window.scrollTo({ top: 0 });
  };

  if (!data) {
    return (
      <div className="text-center text-muted-foreground py-12">
        Loading strategy descriptions...
      </div>
    );
  }

  const activeStrategy = data.strategies.find((s) => s.name === active);

  return (
    <div className="space-y-6">
      {/* Breadcrumb */}
      <div className="text-sm text-muted-foreground">
        <Link to="/rules" className="hover:text-foreground transition-colors">
          Rules
        </Link>
        <span className="mx-2">/</span>
        <span className="text-foreground">Strategy Guide</span>
      </div>

      <div className="flex flex-col lg:flex-row gap-4 lg:gap-8">
        {/* Sidebar */}
        <StrategyNav
          strategies={data.strategies}
          active={active}
          onSelect={handleSelect}
        />

        {/* Main content */}
        <div className="flex-1 min-w-0 space-y-8">
          {activeStrategy && (
            <StrategyDetail
              strategy={activeStrategy}
              concepts={data.common_concepts}
            />
          )}

          <Separator />

          <CommonConceptsSection concepts={data.common_concepts} />
        </div>
      </div>
    </div>
  );
}
