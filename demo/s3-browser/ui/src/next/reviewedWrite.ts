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
  type ConfigApplyResponse,
  type EncryptionDowngrade,
  type ConfirmHeaders,
  type IamImportSummary,
  type SectionApplyResponse,
  type SectionName,
  type SectionRead,
} from '../adminApi';
import { applySection, dryRunSection } from '../applySection';
import { StorageAskCancelled } from '../confirmBroker';
import { isSessionExpired } from '../errorHandling';
import { storageRows, type StorageRefusal } from '../storageChange';
import { openAccessOf, type OpenAccessChange } from '../openAccess';

/**
 * A change after its review. The body, the version of the read it came
 * from, the confirmations and the facts that the review showed are frozen
 * here: the write sends this copy, never the inputs of the form.
 */
export interface Reviewed<S> {
  plan: SectionApplyResponse;
  body: unknown;
  /** The read that `body` was built from: the write sends its version as If-Match. */
  read: SectionRead<unknown>;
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
  const read = await getSectionVersioned<T>(section);
  const planned = build({ section: read.body, extra: (await extra?.()) as X });
  // Storage rows and downgrades are confirmed in the dry run; the write sends the same confirmations.
  const { answer: plan, confirm, cancelled } = await dryRunSection(section, planned.body, read, planned.confirm);
  if (cancelled) return { ok: false, cancelled: true, error: undefined };
  return plan.ok ? { ok: true, reviewed: { plan, body: planned.body, read, confirm, shown: planned.shown } } : { ok: false, error: plan.error, downgrades: plan.encryption_downgrades };
}

/** The write of a reviewed change. `purge` adds the option of the same write; it is no part of the review. */
function applyReviewed<S>(qc: ReturnType<typeof useQueryClient>, section: SectionName, r: Reviewed<S>, purge: boolean) {
  return applySection(qc, section, r.body, r.read, purge ? { ...r.confirm, purgePlaintextVersions: true } : r.confirm);
}

interface Words {
  /** The sentence for a refusal of the dry run or of the write. */
  refusal: (error: string | undefined) => string;
  /** The sentence for a failed request. */
  failure: (e: unknown, fallback: string) => string;
}

/** What a dry run answers: the frozen review, or the server's refusal. */
export type ReviewOutcome<R> = { ok: true; reviewed: R } | { ok: false; error: string | undefined; downgrades?: EncryptionDowngrade[]; storage?: StorageRefusal; cancelled?: true };

/** What a write answers; `error` is set when it is refused. */
interface WriteAnswer extends StorageRefusal {
  ok: boolean;
  error?: string;
  encryption_downgrades?: EncryptionDowngrade[];
}

/** What a refusal asks the user to confirm: downgrades, storage rows and more access without a key. */
export interface Confirmables {
  downgrades: EncryptionDowngrade[];
  storage: StorageRefusal;
  openAccess: OpenAccessChange | null;
}

/**
 * THE state of a two-step dialog: choose, then review, then one write.
 * One request runs at a time. The review step shows `reviewed` and the
 * write sends that copy, never the inputs of the form.
 */
function useReviewSteps<R>(onSessionExpired: () => void, words: Words, onConflict?: string, onConfirmables?: (c: Confirmables) => void) {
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
      // A closed tick dialog: the refusal stands, and it is no failure to show.
      if (e instanceof StorageAskCancelled) return;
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

  /**
   * A refusal that lists downgrades, storage rows or open access goes to `onConfirmables` when the dialog has a confirm control
   * for them (it then shows no text); a dialog without one shows the plain text that the API layer made of it.
   */
  const refused = (error: string | undefined, downgrades: EncryptionDowngrade[] | undefined, storage: StorageRefusal | undefined) => {
    const list = downgrades ?? [];
    // `storage` is the whole refusal body: the open-access change rides in it.
    const openAccess = openAccessOf(storage);
    if (onConfirmables && (list.length > 0 || storageRows(storage).length > 0 || openAccess)) {
      setReviewed(null);
      setError(null);
      onConfirmables({ downgrades: list, storage: storage ?? {}, openAccess });
    } else setError(words.refusal(error));
  };

  /** Run the dry run; on success the dialog shows the review of exactly this copy. */
  const review = (dryRun: () => Promise<ReviewOutcome<R>>, onShown?: () => void) =>
    guard(async () => {
      const out = await dryRun();
      // The confirm host was closed: the dialog stays on its choose step, with no error.
      if (!out.ok && out.cancelled) return;
      if (!out.ok) {
        refused(out.error, out.downgrades, out.storage);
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
        refused(res.error, res.encryption_downgrades, res);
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
  /** The confirmations that the review started with: the write sends the same ones. */
  confirm: ConfirmHeaders;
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
  /** `confirm` in the answer: what the dry run confirmed on its own (a tick); the write sends it. */
  dryRun: (text: string, confirm: ConfirmHeaders) => Promise<{ ok: true; plan: P; version: string | null; confirm?: ConfirmHeaders } | { ok: false; error: string | undefined; downgrades?: EncryptionDowngrade[]; storage?: StorageRefusal; cancelled?: true }>;
  write: (text: string, version: string | null, confirm: ConfirmHeaders) => Promise<A>;
}, onConfirmables?: (c: Confirmables) => void) {
  const steps = useReviewSteps<ReviewedDocument<P, S>>(onSessionExpired, words, words.conflict, onConfirmables);
  const review = (text: string, shown: S, confirm: ConfirmHeaders = {}) =>
    steps.review(async () => {
      const out = await ops.dryRun(text, confirm);
      return out.ok ? { ok: true, reviewed: { text, confirm: out.confirm ?? confirm, version: out.version, plan: out.plan, shown } } : out;
    });
  const apply = (done: (answer: A) => void) => steps.apply((r) => ops.write(r.text, r.version, r.confirm), done);
  return { ...steps, review, apply };
}

/**
 * The settings YAML: the dry run of the validator, then the apply of the same text. `warnings` is what the review lists.
 * A refusal that lists downgrades or storage rows goes to `onConfirmables`; `review(text, null, confirm)` sends the same text with those confirmed.
 */
export function useReviewedSettingsYaml(onSessionExpired: () => void, words: Words & { conflict: string }, afterApply: () => Promise<void>, onConfirmables: (c: Confirmables) => void) {
  return useReviewedDocument<string[], null, ConfigApplyResponse & WriteAnswer>(onSessionExpired, words, {
    dryRun: async (text, confirm) => {
      const version = await getConfigDocumentVersion();
      const res = await validateConfigYaml(text, confirm);
      return res.ok ? { ok: true, plan: res.warnings ?? [], version } : { ok: false, error: res.error, downgrades: res.encryption_downgrades, storage: res };
    },
    write: async (text, version, confirm) => {
      const res = await applyConfigYaml(text, version, confirm);
      if (res.applied) await afterApply();
      return { ...res, ok: res.applied };
    },
  }, onConfirmables);
}

/** The full IAM YAML: the dry run with the counts and the version of the IAM set it read, then the apply of the same text. */
export function useReviewedIamYaml(onSessionExpired: () => void, words: Words & { conflict: string }, afterApply: () => Promise<void>) {
  return useReviewedDocument<IamImportSummary, null, IamImportSummary & WriteAnswer>(onSessionExpired, words, {
    dryRun: async (text, confirm) => {
      try {
        const plan = await validateFullIamYaml(text, confirm);
        return { ok: true, plan, version: plan.version ?? null, confirm: plan.confirm };
      } catch (e) {
        if (e instanceof StorageAskCancelled) return { ok: false, error: undefined, cancelled: true };
        throw e;
      }
    },
    write: async (text, version, confirm) => {
      const done = await applyFullIamYaml(text, version, confirm);
      await afterApply();
      return { ...done, ok: true };
    },
  });
}
