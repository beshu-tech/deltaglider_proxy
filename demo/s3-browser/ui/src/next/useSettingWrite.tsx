import { useCallback, useEffect, useMemo, useRef, useState, type ReactNode } from 'react';
import { useQueryClient } from '@tanstack/react-query';
import { isGone, isGoneEntity, type AdminEntity } from '../adminFailure';
import { isSessionExpired } from '../errorHandling';
import { StatusText } from '../kit/Status';
import { useToast } from '../kit/toastContext';
import { failureToast, failureSentence } from './errorText';
import { mayRetry } from './retryOffer';
import { answerNotes, EditGoneError, ListChangedError, throwIfRefused, writeList, type ListTarget, type Versioned, type WriteAnswer } from './settingWrite';

interface WriteConflict {
  text: string;
  busy: boolean;
  reapply: () => void;
  discard: () => void;
}

interface ListWriteOptions {
  failText: string;
  /** The banner sentence while the edit waits: what changed elsewhere; a function reads it after the refusal's read. */
  conflictText: string | (() => string);
  /** The toast when the edit no longer applies (its item is gone); a function reads the sentence from the read after the refusal (null: the default). */
  goneText?: string | ((fresh: Versioned<unknown, unknown> | undefined) => string | null);
  /** Refetch what the page shows (after a write and after a conflict). */
  done?: () => Promise<unknown> | void;
  /** A dialog sent it: a failure is thrown for the dialog to show, not a toast (the page is inert behind it). */
  inDialog?: boolean;
}

/** The writes of one Settings page: failures as a toast with Retry, server answers and a waiting edit in its banner. */
export interface PageWrites {
  notes: string[];
  conflict: WriteConflict | null;
  dismissNotes: () => void;
  /** Keeps the facts of an answer (written by a dialog) in the banner. */
  report: (answer: WriteAnswer | void | null) => void;
  /** One write. `null` from `write`: nothing was sent, and nothing is said. True when it was stored. */
  run: (write: () => Promise<WriteAnswer | void | null>, opts: { failText: string; retry?: () => void }) => Promise<boolean>;
  /** A dialog's write failed: true when the item is gone and the page left it (a toast says so); false: the dialog shows the failure itself. */
  settleGone: (e: unknown, failText: string) => boolean;
  /** One edit of a list, from the list the user saw; a change elsewhere keeps the edit and offers Reload and Apply. */
  list: <V, K>(target: ListTarget<V, K>, base: Versioned<V, K>, edit: (current: V) => V | null, opts: ListWriteOptions) => Promise<boolean>;
}

/**
 * `onGone`: the page shows one entity (a user, a group) and a write found it deleted: the page leaves it.
 * `own`: the entity of the page; another item that is gone (a member) only reads the lists again, and a toast says so.
 */
export function usePageWrites(onSessionExpired: () => void, onGone?: () => void, own?: AdminEntity): PageWrites {
  const toast = useToast();
  const qc = useQueryClient();
  const [notes, setNotes] = useState<string[]>([]);
  const [conflict, setConflict] = useState<WriteConflict | null>(null);
  const latest = useRef({ toast, onSessionExpired, onGone, own, qc });
  useEffect(() => {
    latest.current = { toast, onSessionExpired, onGone, own, qc };
  });

  const report = useCallback((answer: WriteAnswer | void | null) => {
    const next = answerNotes(answer);
    if (next.length > 0) setNotes(next);
  }, []);

  const fail = useCallback((e: unknown, failText: string, retry?: () => void) => {
    if (isSessionExpired(e)) latest.current.onSessionExpired();
    else if (isGone(e) && latest.current.onGone) {
      // Nothing to retry: the page goes back to its list, and the toast says why.
      latest.current.toast(failureToast(failureSentence(e, failText)));
      if (!latest.current.own || isGoneEntity(e, latest.current.own)) latest.current.onGone();
      else void latest.current.qc.invalidateQueries();
    // A refusal, and a stale version, would come back the same: no Retry.
    } else latest.current.toast(failureToast(failureSentence(e, failText), retry && mayRetry(e) ? { label: 'Retry', onAction: retry } : undefined));
  }, []);

  const settleGone = useCallback((e: unknown, failText: string) => {
    if (!isGone(e) || !latest.current.onGone) return false;
    fail(e, failText);
    return true;
  }, [fail]);

  const run = useCallback<PageWrites['run']>(
    async (write, { failText, retry }) => {
      try {
        const answer = await write();
        if (answer === null) return false;
        throwIfRefused(answer, failText);
        report(answer);
        return true;
      } catch (e) {
        fail(e, failText, retry);
        return false;
      }
    },
    [fail, report],
  );

  const list = useCallback(
    <V, K>(target: ListTarget<V, K>, start: Versioned<V, K>, edit: (current: V) => V | null, opts: ListWriteOptions): Promise<boolean> => {
      const attempt = async (base: Versioned<V, K>): Promise<boolean> => {
        try {
          report(await writeList(target, base, edit));
          setConflict(null);
          await opts.done?.();
          return true;
        } catch (e) {
          if (e instanceof ListChangedError) {
            const reapply = async () => {
              setConflict((c) => c && { ...c, busy: true });
              try {
                // The dialog is gone, so the notice says that the change went through.
                if (await attempt(await target.load())) latest.current.toast({ title: 'Change applied' });
              } catch (err) {
                setConflict((c) => c && { ...c, busy: false });
                fail(err, opts.failText);
              }
            };
            setConflict({ text: typeof opts.conflictText === 'string' ? opts.conflictText : opts.conflictText(), busy: false, reapply: () => void reapply(), discard: () => setConflict(null) });
            await opts.done?.();
          } else if (e instanceof EditGoneError) {
            setConflict(null);
            const named = typeof opts.goneText === 'function' ? opts.goneText(e.fresh) : null;
            latest.current.toast(named ? failureToast(named) : { title: (typeof opts.goneText === 'string' ? opts.goneText : null) ?? 'The item changed or was removed in the meantime, so nothing was saved' });
            await opts.done?.();
          } else {
            setConflict(null);
            if (opts.inDialog && !isSessionExpired(e) && !(isGone(e) && latest.current.onGone)) throw e;
            fail(e, opts.failText, () => void attempt(base));
          }
          return false;
        }
      };
      return attempt(start);
    },
    [fail, report],
  );

  return useMemo(() => ({ notes, conflict, dismissNotes: () => setNotes([]), report, run, list, settleGone }), [notes, conflict, report, run, list, settleGone]);
}

type SaveState = 'idle' | 'saving' | 'saved';

/**
 * A value that applies at once: the control shows the new value while it
 * saves, a quiet Saved after, and on failure the stored value and a toast
 * with Retry. `write` refetches before it resolves, so `stored` is current.
 */
export function useInstantSetting<V>(stored: V, page: PageWrites, write: (value: V) => Promise<WriteAnswer | void | null>, failText: string) {
  const [shown, setShown] = useState<{ value: V } | null>(null);
  const [state, setState] = useState<SaveState>('idle');
  useEffect(() => {
    if (state !== 'saved') return;
    const t = window.setTimeout(() => setState('idle'), 4000);
    return () => window.clearTimeout(t);
  }, [state]);
  const set = async (value: V): Promise<boolean> => {
    setShown({ value });
    setState('saving');
    const ok = await page.run(() => write(value), { failText, retry: () => void set(value) });
    setShown(null);
    setState(ok ? 'saved' : 'idle');
    return ok;
  };
  const status: ReactNode = state === 'saving' ? 'Saving…' : state === 'saved' ? <StatusText tone="ok">Saved</StatusText> : undefined;
  return { value: shown ? shown.value : stored, isPending: state === 'saving', status, set };
}
