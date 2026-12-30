// THE state of a confirm dialog on a row: the held row, its ticks, and the press.
import { useRef, useState } from 'react';
import { linkedChanges, mintHeld, RowStale, type Change, type Held, type Mark } from './heldRow';

const TICK_FIRST = 'Tick each change of the other admin that goes with yours, then press again';

export interface HeldState<R, K, A, M extends Mark | null = Mark | null> {
  held: Held<R, K, M>;
  action: A;
  /** The changes that wait for a tick before the press. */
  ticks: readonly Change[];
  ticked: readonly string[];
}

export interface PressOptions {
  /** The fields the press writes that `LINKED_FIELDS` ties to others (Turn On: `enabled`). */
  links?: readonly string[];
  /** The row is gone: the dialog closed; say so (a toast that stays). */
  gone: (message: string) => void;
  /** Any other failure: the sentence the dialog shows, or null when nothing stays in it. */
  fail: (e: unknown) => string | null;
}

/**
 * THE state of a confirm dialog on a row: each press sends the held row; a refusal holds the stored row and answers the line.
 * `lane` marks each read of the row in its write lane (an IAM row), so the press follows the writes of the page that came after the read.
 */
export function useHeldRow<R, K = unknown, A = void>(): HeldRow<R, K, A, null>;
export function useHeldRow<R, K = unknown, A = void>(lane: (row: R) => Mark): HeldRow<R, K, A, Mark>;
export function useHeldRow<R, K = unknown, A = void>(lane?: (row: R) => Mark): HeldRow<R, K, A> {
  const [state, setState] = useState<HeldState<R, K, A> | null>(null);
  const live = useRef<HeldState<R, K, A> | null>(null);
  const session = useRef(0);
  const markOf = (row: R): Mark | null => lane?.(row) ?? null;
  const put = (next: HeldState<R, K, A> | null) => {
    live.current = next;
    setState(next);
  };
  const open = (row: R, version: K, action: A) => {
    session.current += 1;
    put({ held: mintHeld(row, version, markOf(row)), action, ticks: [], ticked: [] });
  };
  const close = () => {
    session.current += 1;
    put(null);
  };
  const setTicked = (ticked: readonly string[]) => {
    if (live.current) put({ ...live.current, ticked });
  };
  /** The press: `work` gets the held row; a refusal holds the stored row, so the next press sends its version. No retry. */
  const press = async (work: (held: Held<R, K>, action: A) => Promise<void>, opts: PressOptions): Promise<string | null> => {
    const now = live.current;
    if (!now) return null;
    if (now.ticks.some((c) => !now.ticked.includes(c.path))) return TICK_FIRST;
    const id = session.current;
    try {
      await work(now.held, now.action);
      if (session.current === id) close();
      return null;
    } catch (e) {
      if (session.current !== id) return null;
      if (!(e instanceof RowStale)) return opts.fail(e);
      const stale = e as RowStale<R, K>;
      if (!stale.fresh) {
        close();
        opts.gone(stale.message);
        return null;
      }
      const ticks = linkedChanges(opts.links ?? [], stale.changed);
      put({ held: mintHeld(stale.fresh.row, stale.fresh.version, markOf(stale.fresh.row)), action: now.action, ticks, ticked: [] });
      return ticks.length > 0 ? `${stale.message}. ${TICK_FIRST}` : stale.message;
    }
  };
  return { state, open, close, setTicked, press };
}

/** The dialog state of `useHeldRow`; `M` is `Mark` when it was given a lane, so its press hands an IAM writer a `Laned` row. */
export interface HeldRow<R, K, A, M extends Mark | null = Mark | null> {
  state: HeldState<R, K, A, M> | null;
  open: (row: R, version: K, action: A) => void;
  close: () => void;
  setTicked: (ticked: readonly string[]) => void;
  press: (work: (held: Held<R, K, M>, action: A) => Promise<void>, opts: PressOptions) => Promise<string | null>;
}
