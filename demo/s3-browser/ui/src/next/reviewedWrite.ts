// The review step of a dialog: one read, one dry run, and the write that sends exactly what was reviewed.
import { useQueryClient } from '@tanstack/react-query';
import { useRef, useState } from 'react';
import {
  applyConfigYaml,
  applyFullIamYaml,
  ConfigConflictError,
  getSectionVersioned,
  validateConfigYaml,
  validateFullIamYaml,
  validateSection,
  type ConfigApplyResponse,
  type ConfirmHeaders,
  type IamImportSummary,
  type SectionApplyResponse,
  type SectionName,
} from '../adminApi';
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

/** One read of the section, the body built from it, and the server's dry run of that body. Nothing is written. */
async function reviewSection<S, T = unknown>(
  section: SectionName,
  make: (current: T) => unknown,
  confirm: ConfirmHeaders | undefined,
  shown: S,
): Promise<ReviewOutcome<Reviewed<S>>> {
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
}

/** What a dry run answers: the frozen review, or the server's refusal. */
export type ReviewOutcome<R> = { ok: true; reviewed: R } | { ok: false; error: string | undefined };

/** What a write answers; `error` is set when it is refused. */
interface WriteAnswer {
  ok: boolean;
  error?: string;
}

/**
 * THE state of a two-step dialog: choose, then review, then one write.
 * One request runs at a time. The review step shows `reviewed` and the
 * write sends that copy, never the inputs of the form.
 */
function useReviewSteps<R>(onSessionExpired: () => void, words: Words, onConflict?: string) {
  const [reviewed, setReviewed] = useState<R | null>(null);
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
      else if (e instanceof ConfigConflictError && onConflict !== undefined) {
        setReviewed(null);
        setError(onConflict);
      } else setError(words.failure(e, fallback));
    } finally {
      sending.current = false;
      setBusy(false);
    }
  };

  /** Run the dry run; on success the dialog shows the review of exactly this copy. */
  const review = (dryRun: () => Promise<ReviewOutcome<R>>, onShown?: () => void) =>
    guard(async () => {
      const out = await dryRun();
      if (!out.ok) {
        setError(words.refusal(out.error));
        return;
      }
      setReviewed(out.reviewed);
      onShown?.();
    }, 'The proxy did not check the change');

  /** Send the reviewed copy and nothing else. */
  const apply = <A extends WriteAnswer>(write: (r: R) => Promise<A>, done: (answer: A) => void) =>
    guard(async () => {
      if (!reviewed) return;
      const res = await write(reviewed);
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
  return { reviewed, busy, error, setError, review, apply, back };
}

/**
 * A section change in two steps. A write that the server refuses as stale
 * returns to the choose step with `words.conflict`.
 */
export function useReviewedWrite<S>(section: SectionName, onSessionExpired: () => void, words: Words & {
  /** The sentence when the section changed after the review: the user reviews again. */
  conflict: string;
}) {
  const qc = useQueryClient();
  const [purge, setPurge] = useState(false);
  const steps = useReviewSteps<Reviewed<S>>(onSessionExpired, words, words.conflict);

  /** Read, build, dry-run. */
  const review = <T = unknown>(make: (current: T) => unknown, confirm: ConfirmHeaders | undefined, shown: S) =>
    steps.review(() => reviewSection<S, T>(section, make, confirm, shown), () => setPurge(false));

  const apply = (done: (res: SectionApplyResponse) => void) => steps.apply((r) => applyReviewed(qc, section, r, purge), done);

  return { ...steps, review, apply, purge, setPurge };
}

/** A text document after its review: the text that the dry run read, and what it answered. */
export interface ReviewedDocument<P, S> {
  text: string;
  plan: P;
  shown: S;
}

/**
 * A whole-document change in two steps (a YAML text): the dry run reads
 * `text`, and the write sends that same text, however the form changes.
 * The document routes have no version to send, so there is no stale answer.
 */
export function useReviewedDocument<P, S, A extends WriteAnswer>(onSessionExpired: () => void, words: Words, ops: {
  dryRun: (text: string) => Promise<{ ok: true; plan: P } | { ok: false; error: string | undefined }>;
  write: (text: string) => Promise<A>;
}) {
  const steps = useReviewSteps<ReviewedDocument<P, S>>(onSessionExpired, words);
  const review = (text: string, shown: S) =>
    steps.review(async () => {
      const out = await ops.dryRun(text);
      return out.ok ? { ok: true, reviewed: { text, plan: out.plan, shown } } : out;
    });
  const apply = (done: (answer: A) => void) => steps.apply((r) => ops.write(r.text), done);
  return { ...steps, review, apply };
}

/** The settings YAML: the dry run of the validator, then the apply of the same text. `warnings` is what the review lists. */
export function useReviewedSettingsYaml(onSessionExpired: () => void, words: Words, afterApply: () => Promise<void>) {
  return useReviewedDocument<string[], null, ConfigApplyResponse & WriteAnswer>(onSessionExpired, words, {
    dryRun: async (text) => {
      const res = await validateConfigYaml(text);
      return res.ok ? { ok: true, plan: res.warnings ?? [] } : { ok: false, error: res.error };
    },
    write: async (text) => {
      const res = await applyConfigYaml(text);
      if (res.applied) await afterApply();
      return { ...res, ok: res.applied };
    },
  });
}

/** The full IAM YAML: the dry run with the counts, then the apply of the same text. */
export function useReviewedIamYaml(onSessionExpired: () => void, words: Words, afterApply: () => Promise<void>) {
  return useReviewedDocument<IamImportSummary, null, IamImportSummary & WriteAnswer>(onSessionExpired, words, {
    dryRun: async (text) => ({ ok: true, plan: await validateFullIamYaml(text) }),
    write: async (text) => {
      const done = await applyFullIamYaml(text);
      await afterApply();
      return { ...done, ok: true };
    },
  });
}
