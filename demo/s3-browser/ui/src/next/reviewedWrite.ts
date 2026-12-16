// The review step of a dialog: one read, one dry run, and the write that sends exactly what was reviewed.
import { useQueryClient } from '@tanstack/react-query';
import { useRef, useState } from 'react';
import { ConfigConflictError, getSectionVersioned, validateSection, type ConfirmHeaders, type SectionApplyResponse, type SectionName } from '../adminApi';
import { applySection } from '../applySection';
import { isSessionExpired } from '../errorHandling';

/**
 * A change after its review. The body, the version of the read it came
 * from, the confirmations and the facts that the review showed are frozen
 * here: the write sends this copy, never the inputs of the form.
 */
export interface Reviewed<S> {
  plan: SectionApplyResponse;
  body: unknown;
  /** The version of the read that `body` was built from: the write sends it as If-Match. */
  version: string | null;
  confirm: ConfirmHeaders | undefined;
  /** What the review shows, taken when it started. */
  shown: S;
}

type ReviewOutcome<S> = { ok: true; reviewed: Reviewed<S> } | { ok: false; error: string | undefined };

/** One read of the section, the body built from it, and the server's dry run of that body. Nothing is written. */
async function reviewSection<S, T = unknown>(
  section: SectionName,
  make: (current: T) => unknown,
  confirm: ConfirmHeaders | undefined,
  shown: S,
): Promise<ReviewOutcome<S>> {
  const { body: current, version } = await getSectionVersioned<T>(section);
  const body = make(current);
  const plan = await validateSection(section, body, confirm);
  return plan.ok ? { ok: true, reviewed: { plan, body, version, confirm, shown } } : { ok: false, error: plan.error };
}

/** The write of a reviewed change. `purge` adds the option of the same write; it is no part of the review. */
function applyReviewed<S>(qc: ReturnType<typeof useQueryClient>, section: SectionName, r: Reviewed<S>, purge: boolean) {
  return applySection(qc, section, r.body, r.version, purge ? { ...r.confirm, purgePlaintextVersions: true } : r.confirm);
}

interface Words {
  /** The sentence for a refusal of the dry run or of the write. */
  refusal: (error: string | undefined) => string;
  /** The sentence for a failed request. */
  failure: (e: unknown, fallback: string) => string;
  /** The sentence when the section changed after the review: the user reviews again. */
  conflict: string;
}

/**
 * The state of a two-step dialog: choose, then review, then one write.
 * One request runs at a time. A write that the server refuses as stale
 * returns to the choose step with `words.conflict`.
 */
export function useReviewedWrite<S>(section: SectionName, onSessionExpired: () => void, words: Words) {
  const qc = useQueryClient();
  const [reviewed, setReviewed] = useState<Reviewed<S> | null>(null);
  const [purge, setPurge] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const sending = useRef(false);

  const guard = async (work: () => Promise<void>, fallback: string) => {
    if (sending.current) return;
    sending.current = true;
    setBusy(true);
    setError(null);
    try {
      await work();
    } catch (e) {
      if (isSessionExpired(e)) onSessionExpired();
      else if (e instanceof ConfigConflictError) {
        setReviewed(null);
        setError(words.conflict);
      } else setError(words.failure(e, fallback));
    } finally {
      sending.current = false;
      setBusy(false);
    }
  };

  /** Read, build, dry-run; on success the dialog shows the review of exactly this copy. */
  const review = <T = unknown>(make: (current: T) => unknown, confirm: ConfirmHeaders | undefined, shown: S) =>
    guard(async () => {
      const out = await reviewSection<S, T>(section, make, confirm, shown);
      if (!out.ok) {
        setError(words.refusal(out.error));
        return;
      }
      setReviewed(out.reviewed);
      setPurge(false);
    }, 'The proxy did not check the change');

  /** Send the reviewed copy and nothing else. */
  const apply = (done: (res: SectionApplyResponse) => void) =>
    guard(async () => {
      if (!reviewed) return;
      const res = await applyReviewed(qc, section, reviewed, purge);
      if (!res.ok) {
        setError(words.refusal(res.error));
        return;
      }
      done(res);
    }, 'The proxy did not apply the change');

  const back = () => {
    if (busy) return;
    setReviewed(null);
    setError(null);
  };
  return { reviewed, purge, setPurge, busy, error, setError, review, apply, back };
}
