// The review step of a dialog: one read, one dry run, and the write that sends exactly what was reviewed.
import { useQueryClient } from '@tanstack/react-query';
import { useRef, useState } from 'react';
import {
  applyConfigYaml,
  applyFullIamYaml,
  ConfigConflictError,
  getConfigDocumentVersion,
  getSectionVersioned,
  isStaleVersion,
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

/** What a review builds from its read: the body, the confirmations and what the review shows. */
export interface Planned<S> {
  body: unknown;
  confirm?: ConfirmHeaders;
  shown: S;
}

/** What `build` may use: the section and what `extra` read right after it. Nothing page-cached. */
interface Read<T, X> {
  section: T;
  extra: X;
}

/**
 * One read of the section (its version is the If-Match of the write), the
 * reads that the dialog needs besides (after it, so they are never older
 * than the version), the change built from them and the server's dry run of that body. Nothing is written.
 */
async function reviewSection<S, T, X>(
  section: SectionName,
  build: (read: Read<T, X>) => Planned<S>,
  extra: (() => Promise<X>) | undefined,
): Promise<ReviewOutcome<Reviewed<S>>> {
  const { body: current, version } = await getSectionVersioned<T>(section);
  const planned = build({ section: current, extra: (await extra?.()) as X });
  const plan = await validateSection(section, planned.body, planned.confirm);
  return plan.ok ? { ok: true, reviewed: { plan, body: planned.body, version, confirm: planned.confirm, shown: planned.shown } } : { ok: false, error: plan.error };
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
      else if ((e instanceof ConfigConflictError || isStaleVersion(e)) && onConflict !== undefined) {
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

  /**
   * Read, build, dry-run. `build` gets the read and returns the whole
   * change: the body, the confirmations and what the review shows. It uses
   * nothing that the page cached before the read: another admin may have
   * changed it, and the write must not undo that. `extra` is a second read
   * (a view of the server) that `build` needs.
   */
  const review = <T = unknown, X = undefined>(build: (read: Read<T, X>) => Planned<S>, extra?: () => Promise<X>) =>
    steps.review(() => reviewSection<S, T, X>(section, build, extra), () => setPurge(false));

  const apply = (done: (res: SectionApplyResponse) => void) => steps.apply((r) => applyReviewed(qc, section, r, purge), done);

  return { ...steps, review, apply, purge, setPurge };
}

/** A text document after its review: the text that the dry run read, the version it was read at, and what it answered. */
interface ReviewedDocument<P, S> {
  text: string;
  /** The version of the document at the dry run: the write sends it as If-Match. */
  version: string | null;
  plan: P;
  shown: S;
}

/**
 * A whole-document change in two steps (a YAML text): the dry run reads
 * `text`, and the write sends that same text with the version that the dry
 * run saw, however the form changes. A document that changed in between is
 * refused (409): the dialog goes back to the check step, with the text kept.
 */
function useReviewedDocument<P, S, A extends WriteAnswer>(onSessionExpired: () => void, words: Words & { conflict: string }, ops: {
  /** Reads the version BEFORE the dry run, so the write is refused when the document moved after it. */
  dryRun: (text: string) => Promise<{ ok: true; plan: P; version: string | null } | { ok: false; error: string | undefined }>;
  write: (text: string, version: string | null) => Promise<A>;
}) {
  const steps = useReviewSteps<ReviewedDocument<P, S>>(onSessionExpired, words, words.conflict);
  const review = (text: string, shown: S) =>
    steps.review(async () => {
      const out = await ops.dryRun(text);
      return out.ok ? { ok: true, reviewed: { text, version: out.version, plan: out.plan, shown } } : out;
    });
  const apply = (done: (answer: A) => void) => steps.apply((r) => ops.write(r.text, r.version), done);
  return { ...steps, review, apply };
}

/** The settings YAML: the dry run of the validator, then the apply of the same text. `warnings` is what the review lists. */
export function useReviewedSettingsYaml(onSessionExpired: () => void, words: Words & { conflict: string }, afterApply: () => Promise<void>) {
  return useReviewedDocument<string[], null, ConfigApplyResponse & WriteAnswer>(onSessionExpired, words, {
    dryRun: async (text) => {
      const version = await getConfigDocumentVersion();
      const res = await validateConfigYaml(text);
      return res.ok ? { ok: true, plan: res.warnings ?? [], version } : { ok: false, error: res.error };
    },
    write: async (text, version) => {
      const res = await applyConfigYaml(text, version);
      if (res.applied) await afterApply();
      return { ...res, ok: res.applied };
    },
  });
}

/** The full IAM YAML: the dry run with the counts and the version of the IAM set it read, then the apply of the same text. */
export function useReviewedIamYaml(onSessionExpired: () => void, words: Words & { conflict: string }, afterApply: () => Promise<void>) {
  return useReviewedDocument<IamImportSummary, null, IamImportSummary & WriteAnswer>(onSessionExpired, words, {
    dryRun: async (text) => {
      const plan = await validateFullIamYaml(text);
      return { ok: true, plan, version: plan.version ?? null };
    },
    write: async (text, version) => {
      const done = await applyFullIamYaml(text, version);
      await afterApply();
      return { ...done, ok: true };
    },
  });
}
