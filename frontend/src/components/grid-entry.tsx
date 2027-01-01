import { useRef, useState } from 'react';
import { loadedWasm } from '@/hooks/use-wasm';

const palette = Array.from({ length: 15 }, (_, i) => String(i - 2));

export function GridPreview({ grid }: { grid: number[] }) {
  return (
    <div className="grid grid-flow-col grid-rows-3 gap-1 my-2 text-center tabular-nums">
      {Array.from({ length: 12 }, (_, i) => (
        <span key={i} className="bg-muted rounded p-1">
          {grid[i] === -3 ? '×' : (grid[i] ?? '·')}
        </span>
      ))}
    </div>
  );
}

export function GridEntry({
  label,
  grid,
  save,
  close,
}: {
  label: string;
  grid?: number[];
  save: (score: number, grid: number[]) => void;
  close: () => void;
}) {
  const [text, setText] = useState(() => grid?.map((v) => (v === -3 ? 'x' : v)).join(' ') ?? '');
  const input = useRef<HTMLInputElement>(null);
  const tokens = text.trim()
    ? text
        .trim()
        .toLowerCase()
        .split(/[\s,]+/)
    : [];
  const values = tokens.map((c) => (c === 'x' ? -3 : Number(c)));
  const valid = tokens.every((c) => palette.includes(c) || c === 'x');
  const score = valid && values.length === 12 ? loadedWasm()?.score_grid(Int8Array.from(values)) : undefined;
  return (
    <dialog
      aria-label={label}
      ref={(el) => {
        if (el && !el.open) {
          el.showModal();
          input.current?.select();
        }
      }}
      onCancel={close}
      className="m-auto w-96 max-w-[95vw] rounded-xl bg-card text-foreground p-4 shadow-xl backdrop:bg-foreground/40"
    >
      <form
        onSubmit={(e) => {
          e.preventDefault();
          if (score !== undefined) save(score, values);
        }}
      >
        <strong>{label}</strong>
        <p className="my-2">
          Enter one column at a time, top to bottom. Type spaces between cards. Use x x x for a cleared column.
        </p>
        <input
          ref={input}
          aria-label="Grid cards"
          className="w-full rounded border p-2 text-base"
          value={text}
          onChange={(e) => setText(e.target.value)}
        />
        <GridPreview grid={valid ? values : []} />
        <div className="grid grid-cols-5 gap-1 my-2">
          {palette.map((c) => (
            <button
              type="button"
              className="bg-muted rounded py-2"
              key={c}
              disabled={values.length >= 12}
              onClick={() => setText(`${text.trim()} ${c}`.trim())}
            >
              {c}
            </button>
          ))}
        </div>
        <button
          type="button"
          disabled={values.length % 3 !== 0 || values.length >= 12}
          onClick={() => setText(`${text.trim()} x x x`.trim())}
        >
          Cleared column
        </button>{' '}
        ·{' '}
        <button type="button" onClick={() => setText(tokens.slice(0, -1).join(' '))}>
          Undo card
        </button>
        <p role="status" className="my-2 font-bold">
          {score !== undefined
            ? `${score} before doubling`
            : valid && values.length < 12
              ? `${values.length} of 12 cards`
              : 'Check the grid.'}
        </p>
        <div className="flex justify-between">
          <button type="button" onClick={close}>
            Cancel
          </button>
          <button
            className="rounded bg-primary text-primary-foreground p-2 disabled:opacity-50"
            disabled={score === undefined}
          >
            Save & next
          </button>
        </div>
      </form>
    </dialog>
  );
}
