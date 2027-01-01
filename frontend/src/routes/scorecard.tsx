import { useCallback, useEffect, useMemo, useState } from 'react';
import { Link, useNavigate, useSearchParams } from 'react-router-dom';
import { ArrowDown, ArrowUp, Crown, Plus, RotateCcw, Trash2, Undo2, X } from 'lucide-react';
import { Button } from '@/components/ui/button';
import { Card, CardContent } from '@/components/ui/card';
import { Input } from '@/components/ui/input';
import { GridEntry } from '@/components/grid-entry';
import { useDocumentTitle } from '@/hooks/use-document-title';
import { cn } from '@/lib/utils';
import { accountErrorMessage } from '@danteb/accounts-client';
import { ScorecardAccount } from '@/components/scorecard-account';
import { useSharedAccount } from '@/lib/shared-accounts';
import {
  END_THRESHOLD, addRound, createGame, deleteRound, isRoundComplete, loadGames, markEdited, parseScore,
  rematch, removeGame, runningTotals, saveGame, setScore, setWentOut, sheetKey, standings,
  type ManualAccountSync, type ManualGame,
} from '@/lib/manual-scorecard';

export default function ScorecardRoute() {
  useDocumentTitle('Scorecard');
  const [params, setParams] = useSearchParams();
  const id = params.get('id');
  const [games, setGames] = useState(() => loadGames());
  const game = games.find((g) => g.id === id) ?? null;

  const refresh = () => setGames(loadGames());
  const open = (g: ManualGame) => {
    saveGame(g);
    refresh();
    setParams({ id: g.id });
  };

  if (params.get('new') !== null) {
    return <Setup initial={[]} onStart={open} onCancel={() => setParams({})} />;
  }
  if (game) return <Scoresheet key={game.id} game={game} onSaved={refresh} onOpen={open} />;
  return (
    <GameList
      games={games}
      onNew={() => setParams({ new: '' })}
      onRematch={(g) => open(rematch(g))}
      onDelete={(g) => { removeGame(g.id); refresh(); }}
    />
  );
}

function GameList({ games, onNew, onRematch, onDelete }: {
  games: ManualGame[];
  onNew: () => void;
  onRematch: (g: ManualGame) => void;
  onDelete: (g: ManualGame) => void;
}) {
  const shared = useSharedAccount();
  const [deleting, setDeleting] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const canDeleteRemote = !!shared.client && shared.account?.kind === 'full';

  const askDelete = (g: ManualGame) => {
    setError(null);
    if (g.account) setDeleting(g.id);
    else if (confirm('Delete this game?')) onDelete(g);
  };
  const deleteEverywhere = async (g: ManualGame) => {
    if (!shared.client) return;
    setBusy(true);
    setError(null);
    try {
      await shared.client.deleteManualGame(g.id);
      setDeleting(null);
      onDelete(g);
    } catch (e) {
      setError(accountErrorMessage(e));
    } finally {
      setBusy(false);
    }
  };

  return (
    <div className="max-w-lg mx-auto space-y-6">
      <div className="space-y-2">
        <h1 className="text-4xl sm:text-5xl">Scorecard</h1>
        <p className="text-lg">
          You play with real cards, and this adds up the points. It is saved on this device and works without internet.
        </p>
      </div>
      <Button className="w-full" size="lg" onClick={onNew}>
        <Plus className="h-4 w-4" /> New game
      </Button>
      {games.length > 0 && (
        <section aria-label="Your games" className="space-y-3">
          <h2 className="text-3xl">Your games</h2>
            {games.map((g) => {
              const st = standings(g);
              const names = Object.fromEntries(g.players.map((p) => [p.seatId, p.name]));
              return (
                <div key={g.id} className="space-y-2 rounded-lg border bg-card p-2 pl-4">
                  <div className="flex items-center gap-2">
                    <Link to={`/scorecard?id=${g.id}`} className="flex-1 min-w-0">
                      <div className="text-lg font-semibold">
                        {g.result
                          ? `Won by ${g.result.winners.map((w) => names[w]).join(' & ')}`
                          : `Not finished, round ${g.rounds.length}`}
                      </div>
                      <div>
                        {st.map((s) => `${names[s.seatId]} ${s.total}`).join(', ')}
                      </div>
                      <div className="text-sm text-muted-foreground">
                        {new Date(g.startedAt).toLocaleString('en-US', { dateStyle: 'medium', timeStyle: 'short' })}
                      </div>
                    </Link>
                    <Button variant="ghost" size="icon" title="New game with same players" onClick={() => onRematch(g)}>
                      <RotateCcw className="h-4 w-4" />
                    </Button>
                    <Button variant="ghost" size="icon" title="Delete game" onClick={() => askDelete(g)}>
                      <Trash2 className="h-4 w-4" />
                    </Button>
                  </div>
                  {deleting === g.id && (
                    <div className="space-y-2" role="group" aria-label="Delete saved game">
                      <p>This game is saved to your account. Delete it from your account too?</p>
                      {!canDeleteRemote && (
                        <p className="text-muted-foreground">Sign in to your saved account to delete it there.</p>
                      )}
                      {error && <p className="text-destructive" role="alert">{error}</p>}
                      <div className="flex flex-wrap gap-2">
                        <Button
                          size="sm" variant="destructive" disabled={!canDeleteRemote || busy}
                          onClick={() => void deleteEverywhere(g)}
                        >
                          Delete here and from my account
                        </Button>
                        <Button size="sm" variant="outline" disabled={busy} onClick={() => { setDeleting(null); onDelete(g); }}>
                          Only on this device
                        </Button>
                        <Button size="sm" variant="ghost" disabled={busy} onClick={() => setDeleting(null)}>Cancel</Button>
                      </div>
                    </div>
                  )}
                </div>
              );
            })}
        </section>
      )}
    </div>
  );
}

function Setup({ initial, onStart, onCancel }: {
  initial: string[];
  onStart: (g: ManualGame) => void;
  onCancel: () => void;
}) {
  const [names, setNames] = useState<string[]>(initial.length ? initial : ['', '']);
  const update = (i: number, v: string) => setNames((n) => n.map((x, j) => (j === i ? v : x)));
  const move = (i: number, d: number) => setNames((n) => {
    const out = [...n];
    [out[i], out[i + d]] = [out[i + d], out[i]];
    return out;
  });

  return (
    <div className="max-w-lg mx-auto space-y-4">
      <h1 className="text-4xl sm:text-5xl">New scorecard</h1>
      <Card>
        <CardContent className="space-y-2">
          <form
            className="space-y-2"
            onSubmit={(e) => { e.preventDefault(); onStart(createGame(names)); }}
          >
            {names.map((name, i) => (
              <div key={i} className="flex flex-wrap items-center gap-1">
                <Input
                  value={name}
                  placeholder={`Player ${i + 1}`}
                  aria-label={`Player ${i + 1} name`}
                  autoFocus={i === 0}
                  onChange={(e) => update(i, e.target.value)}
                />
                <Button type="button" variant="ghost" size="icon" disabled={i === 0} onClick={() => move(i, -1)} aria-label="Move up">
                  <ArrowUp className="h-4 w-4" />
                </Button>
                <Button type="button" variant="ghost" size="icon" disabled={i === names.length - 1} onClick={() => move(i, 1)} aria-label="Move down">
                  <ArrowDown className="h-4 w-4" />
                </Button>
                <Button
                  type="button" variant="ghost" size="icon" disabled={names.length <= 2}
                  onClick={() => setNames((n) => n.filter((_, j) => j !== i))} aria-label="Remove player"
                >
                  <X className="h-4 w-4" />
                </Button>
              </div>
            ))}
            <Button type="button" variant="outline" className="w-full" onClick={() => setNames((n) => [...n, ''])}>
              <Plus className="h-4 w-4" /> Add player
            </Button>
            <div className="flex gap-2 pt-2">
              <Button type="button" variant="ghost" className="flex-1" onClick={onCancel}>Cancel</Button>
              <Button type="submit" size="lg" className="flex-1">Start</Button>
            </div>
          </form>
        </CardContent>
      </Card>
    </div>
  );
}

function ScoreCell({ value, onCommit, round, col, label, preferred, grid }: {
  preferred: boolean;
  grid?: number[];
  value: number | null;
  onCommit: (v: number | null, grid?: number[]) => void;
  round: number;
  col: number;
  label: string;
}) {
  const [text, setText] = useState(value === null ? '' : String(value));
  const [shown, setShown] = useState(value);
  const [open,setOpen] = useState(false);
  const [quick,setQuick] = useState(false);
  const detailed = !quick && (preferred || !!grid);
  // Not in an effect: on a slow device that could run after the first key and wipe it.
  if (shown !== value) {
    setShown(value);
    setText(value === null ? '' : String(value));
  }
  const parsed = parseScore(text);
  const commit = () => {
    if (parsed !== undefined && parsed !== value) onCommit(parsed);
  };
  return (
    <><Input
      type="text"
      inputMode="numeric"
      readOnly={detailed}
      onClick={detailed?()=>setOpen(true):undefined}
      placeholder={detailed?'Grid':''}
      pattern="-?[0-9]*"
      enterKeyHint="next"
      autoComplete="off"
      aria-label={label}
      aria-invalid={parsed === undefined}
      data-cell={`${round}:${col}`}
      className="w-16 px-1 text-center tabular-nums"
      value={text}
      onFocus={(e) => e.currentTarget.select()}
      onChange={(e) => setText(e.target.value)}
      onBlur={commit}
      onKeyDown={(e) => {
        if (e.key === 'Enter') {
          e.preventDefault();
          if (detailed) return setOpen(true);
          commit();
          const next = new CustomEvent('scorecard-next', { detail: { round, col }, bubbles: true });
          e.currentTarget.dispatchEvent(next);
        }
      }}
    />
    <button className="block mx-auto min-h-12 min-w-12 text-xs underline py-1" onClick={()=>detailed?setQuick(true):setOpen(true)}>{detailed?'Quick points':'Enter grid'}</button>
    {open && <GridEntry label={label} grid={grid} close={()=>setOpen(false)} save={(score,cards)=>{
      setText(String(score));setQuick(false);setOpen(false);onCommit(score,cards);
      document.querySelector(`[data-cell="${round}:${col}"]`)?.dispatchEvent(new CustomEvent('scorecard-next',{detail:{round,col},bubbles:true}));
    }}/>}
    </>
  );
}

function Scoresheet({ game: initial, onSaved, onOpen }: {
  game: ManualGame;
  onSaved: () => void;
  onOpen: (g: ManualGame) => void;
}) {
  const navigate = useNavigate();
  const [game, setGame] = useState(initial);
  const [preferred,setPreferred]=useState(()=>localStorage.getItem('skyjo-detailed')==='1');
  const [history, setHistory] = useState<ManualGame[]>([]);
  const [pendingFocus, setPendingFocus] = useState<string | null>(null);

  const apply = useCallback((edited: ManualGame) => {
    const next = markEdited(edited);
    setHistory((h) => [...h.slice(-99), game]);
    setGame(next);
    saveGame(next);
    onSaved();
  }, [game, onSaved]);

  const undo = () => {
    const before = history[history.length - 1];
    if (!before) return;
    // Undo restores scores, not whether the sheet is saved to the account.
    const prev = markEdited(before, game.account);
    setHistory((h) => h.slice(0, -1));
    setGame(prev);
    saveGame(prev);
    onSaved();
  };

  const updateAccount = useCallback((account: ManualAccountSync | undefined, sentKey?: string) => {
    setGame((current) => {
      // A save that finishes after a further edit leaves the sheet to be saved again.
      const stale = account && sentKey !== undefined && sentKey !== sheetKey(current);
      const next = { ...current, account: account && { ...account, dirty: account.dirty || !!stale } };
      saveGame(next);
      return next;
    });
    onSaved();
  }, [onSaved]);

  const running = useMemo(() => runningTotals(game), [game]);
  const final = running[running.length - 1] ?? {};
  const st = standings(game);
  const leaderTotal = st[0]?.total;
  const names = Object.fromEntries(game.players.map((p) => [p.seatId, p.name]));
  const n = game.players.length;

  useEffect(() => {
    if (!pendingFocus) return;
    const el = document.querySelector<HTMLInputElement>(`[data-cell="${pendingFocus}"]`);
    if (el) { el.focus(); setPendingFocus(null); }
  });

  const onNext = (e: Event) => {
    const { round, col } = (e as CustomEvent<{ round: number; col: number }>).detail;
    if (col + 1 < n) return setPendingFocus(`${round}:${col + 1}`);
    if (round + 1 < game.rounds.length) return setPendingFocus(`${round + 1}:0`);
    const sel = document.querySelector<HTMLSelectElement>(`[data-wentout="${round}"]`);
    sel?.focus();
  };

  const tableRef = (el: HTMLDivElement | null) => {
    if (!el) return;
    el.addEventListener('scorecard-next', onNext);
    return () => el.removeEventListener('scorecard-next', onNext);
  };

  const lastComplete = game.rounds.length > 0 && isRoundComplete(game.rounds[game.rounds.length - 1], game.players);
  const nextRound = () => {
    apply(addRound(game));
    setPendingFocus(`${game.rounds.length}:0`);
  };

  return (
    <div className="max-w-3xl mx-auto space-y-4">
      <div className="flex flex-wrap items-center gap-2">
        <h1 className="mr-auto text-4xl sm:text-5xl">Scorecard</h1>
        <Button variant="outline" size="sm" onClick={undo} disabled={!history.length}>
          <Undo2 className="h-4 w-4" /> Undo
        </Button>
        <Button variant="outline" size="sm" onClick={() => navigate('/scorecard')}>All games</Button>
      </div>

      {game.result ? (
        <Card className="border-primary">
          <CardContent className="space-y-3">
            <div className="text-xl font-semibold flex items-center gap-2">
              <Crown className="size-6" aria-hidden />
              {game.result.winners.length > 1 ? 'Tie: ' : ''}
              {game.result.winners.map((w) => names[w]).join(' & ')} {game.result.winners.length > 1 ? 'win' : 'wins'}!
            </div>
            <ol className="space-y-1">
              {game.result.standings.map((s) => (
                <li key={s.seatId} className="flex justify-between tabular-nums">
                  <span>{s.rank}. {names[s.seatId]}</span><span>{s.total}</span>
                </li>
              ))}
            </ol>
            <p className="text-muted-foreground">
              Something wrong? Correct it below, and the result changes with it.
            </p>
            <div className="flex flex-wrap gap-2">
              <Button onClick={() => onOpen(rematch(game))}><RotateCcw className="h-4 w-4" /> New game, same players</Button>
              <Button variant="outline" onClick={nextRound}>Keep playing</Button>
            </div>
          </CardContent>
        </Card>
      ) : null}
      <ScorecardAccount game={game} onAccount={updateAccount} />
      {game.result ? null : (
        <p>
          {leaderTotal !== undefined && `Leading: ${st.filter((s) => s.total === leaderTotal).map((s) => names[s.seatId]).join(' & ')} (${leaderTotal}). `}
          The game ends after the round in which anyone reaches {END_THRESHOLD}.
        </p>
      )}

      <label className="flex min-h-12 items-center gap-2 py-2"><input type="checkbox" checked={preferred} onChange={e=>{setPreferred(e.target.checked);localStorage.setItem('skyjo-detailed',e.target.checked?'1':'0')}}/> Detailed scoring by default</label>
      <div ref={tableRef} className="relative overflow-x-auto rounded-lg border bg-card">
        <table className="w-full border-collapse">
          <thead>
            <tr className="bg-muted/50">
              <th className="sticky left-0 bg-muted p-2 text-left w-10">#</th>
              {game.players.map((p) => (
                <th key={p.seatId} className="p-2 text-center font-medium min-w-20 max-w-28 truncate">
                  {p.name}
                </th>
              ))}
              <th className="p-2 text-left font-medium">Went out</th>
              <th className="p-2"><span className="sr-only">Delete</span></th>
            </tr>
          </thead>
          <tbody>
            {game.rounds.map((r, ri) => (
              <tr key={ri} className="border-t">
                <td className="sticky left-0 bg-card p-2 text-muted-foreground">{ri + 1}</td>
                {game.players.map((p, ci) => {
                  const doubled = r.doubled && r.wentOut === p.seatId;
                  return (
                    <td key={p.seatId} className="p-1 text-center align-top">
                      <ScoreCell
                        key={String(preferred)} preferred={preferred} grid={r.grids?.[p.seatId]}
                        value={r.raw[p.seatId] ?? null}
                        round={ri}
                        col={ci}
                        label={`Round ${ri + 1}, ${p.name}`}
                        onCommit={(v,grid) => apply(setScore(game, ri, p.seatId, v,grid))}
                      />
                      {doubled && (
                        <div className="text-sm text-destructive tabular-nums" title="Went out without the lowest score: doubled">
                          ×2 = {r.scores[p.seatId]}
                        </div>
                      )}
                      <div className="text-sm text-muted-foreground tabular-nums"><span className="sr-only">Total: </span>{running[ri][p.seatId]}</div>
                    </td>
                  );
                })}
                <td className="p-1 align-top">
                  <select
                    data-wentout={ri}
                    aria-label={`Round ${ri + 1}: who went out`}
                    className="h-11 max-w-full rounded-md border border-input bg-card px-2 text-base"
                    value={r.wentOut ?? ''}
                    onChange={(e) => apply(setWentOut(game, ri, e.target.value || null))}
                  >
                    <option value="">—</option>
                    {game.players.map((p) => <option key={p.seatId} value={p.seatId}>{p.name}</option>)}
                  </select>
                </td>
                <td className="p-1 align-top">
                  <Button
                    variant="ghost" size="icon" aria-label={`Delete round ${ri + 1}`}
                    onClick={() => apply(deleteRound(game, ri))}
                  >
                    <Trash2 className="h-4 w-4" />
                  </Button>
                </td>
              </tr>
            ))}
          </tbody>
          <tfoot>
            <tr className="border-t bg-muted/50 font-semibold">
              <td className="sticky left-0 bg-muted p-2 text-sm">Total</td>
              {game.players.map((p) => (
                <td
                  key={p.seatId}
                  className={cn('p-2 text-center tabular-nums', final[p.seatId] === leaderTotal && 'text-primary',
                    (final[p.seatId] ?? 0) >= END_THRESHOLD && 'text-destructive')}
                >
                  {final[p.seatId] ?? 0}
                  {final[p.seatId] === leaderTotal && <Crown className="inline h-3.5 w-3.5 ml-1 -mt-0.5" />}
                </td>
              ))}
              <td colSpan={2} />
            </tr>
          </tfoot>
        </table>
      </div>

      {!game.result && (
        <Button size="lg" className="w-full" onClick={nextRound} disabled={game.rounds.length > 0 && !lastComplete}>
          <Plus className="h-4 w-4" /> Next round
        </Button>
      )}
      <p className="text-muted-foreground">
        Type what everyone's cards add up to and choose who went out first. If that person does not have the
        lowest score alone, their points are doubled for you. The small numbers are the totals so far.
      </p>
    </div>
  );
}
