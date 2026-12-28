/**
 * useSectionEditor — shared editor lifecycle for a config section.
 *
 * Three admin panels (AdmissionPanel, CredentialsModePanel, and every
 * Advanced sub-panel) were each carrying a ~150-LOC copy of the same
 * machinery:
 *
 *   * fetch `getSection(section)` on mount → `resetWith()`
 *   * `useDirtySection` for snapshot/dirty/apply/discard
 *   * Apply flow: read → merge → dry run → open `ApplyDialog` → on confirm
 *     the PUT → `markApplied` → re-read without clobbering new edits
 *   * Snapshot the body at validate time (§F5 fix) so the diff and
 *     the subsequent PUT refer to the same payload even if the user
 *     keeps editing under the dialog
 *   * Unwrap `session-expired` 401s via `onSessionExpired`
 *   * `useApplyHandler` for ⌘S → same action as clicking Apply
 *   * Optimistic concurrency: every review reads the section first and
 *     merges the staged edits onto that read (`draftMerge.threeWay`): a field
 *     this tab did not edit takes the server value, a field that both sides
 *     edited is a conflict that Apply refuses until the operator ticks it.
 *     The dry run and the PUT send the version of that read (`If-Match`); a
 *     409 opens a conflict dialog whose review reads and merges again
 *
 * Keeping three copies in sync was the failure mode — the §F5 fix
 * already had to land three times. This hook is the single place
 * the apply protocol lives.
 *
 * ## Subset vs full body
 *
 * Advanced sub-panels each own a slice of `AdvancedSectionBody`
 * (Caches owns `cache_size_mb`, Logging owns `log_level`, etc.). On
 * GET, they need to filter the server's full body down to their
 * fields; on PUT, the server applies RFC 7396 merge-patch so sibling
 * panels' fields are preserved.
 *
 * AdmissionPanel and CredentialsModePanel own their WHOLE section
 * body — no filtering needed.
 *
 * `pick` is the optional filter. Provide it for subset editing;
 * leave it off for whole-section editing.
 */
import { createElement, useCallback, useEffect, useRef, useState } from 'react';
import { Button, Typography } from 'antd';
import { Modal } from './components/Modal';
import { message } from './toast';
import { AnswerFooter } from './components/AnswerFooter';
import { useQueryClient } from '@tanstack/react-query';
import type { SectionApplyResponse, SectionName, SectionRead } from './adminApi';
import { ConfigConflictError, getSectionVersioned } from './adminApi';
import { SECTION_CONFLICT_TITLE, applySection, dryRunSection, persistFailureText } from './applySection';
import type { ConfirmHeaders } from './adminApi/core';
import { threeWay, type Conflict, type MergeSpec } from './draftMerge';
import { jsonEq, useApplyHandler, useDirtySection } from './useDirtySection';
import { plainError } from './plainError';
import { isSessionExpired } from './errorHandling';

interface UseSectionEditorOptions<Wire, Local = Wire> {
  section: SectionName;
  /**
   * The key this panel's dirty-state + ⌘S apply register under. DECOUPLED
   * from `section`: many panels share one server `SectionName` (e.g. all the
   * Storage sub-panels PUT `storage`), but each must own its OWN sidebar dirty
   * dot rather than lighting every sibling. Pass the panel's nav path
   * (`storage/lifecycle`, `advanced/caches`, …). Defaults to `section` for
   * single-panel sections. The server GET/PUT/validate still target `section`.
   */
  dirtyKey?: string;
  initial: Local;
  onSessionExpired?: () => void;
  /**
   * When set, the fetch-path calls `pick(serverBody)` to produce the
   * local value. Use this when:
   *   (a) the panel owns only a subset of the section's fields; OR
   *   (b) the local shape differs from the wire shape (e.g. the
   *       AdmissionPanel treats the section as a flat array, but the
   *       wire is `{ blocks: [...] }`).
   *
   * Leave off for full-body editing where local === wire.
   */
  pick?: (body: Wire) => Local;
  /**
   * When set, the apply-path calls `toPayload(localValue, read)` to produce
   * the wire body for validate/PUT; `read` is the server body that the
   * review read. Default: `value as unknown as Wire` (full-body editing).
   */
  toPayload?: (value: Local, read: Wire) => Wire;
  /**
   * Error noun for message.error: "Failed to load $noun section: ...".
   * Default: the section name.
   */
  noun?: string;
  /** How the staged edits merge onto a new server read (records, fields, labels). */
  merge: MergeSpec<Local>;
}

/** The conflicts of the open review, for `<ApplyDialog {...conflictProps}>`. */
interface ConflictProps {
  conflicts: Conflict[];
  /** The list changes of mine that "use the server values" dropped, to redo by hand. */
  notApplied: string[];
  overwrite: boolean;
  onOverwrite: (on: boolean) => void;
  onUseServer: () => void;
}

export interface UseSectionEditorResult<Local, Wire = Local> {
  /** Current editable value. */
  value: Local;
  /** Replace the value (bypasses snapshot — callers drive equality).
   *  Accepts a value or a functional updater (`prev => next`) so callers
   *  can mutate-by-id without closing over a stale snapshot. */
  setValue: (next: Local | ((prev: Local) => Local)) => void;
  /** Revert to the last-applied snapshot. */
  discard: () => void;
  /** True when `value` differs from the snapshot. */
  isDirty: boolean;
  /** The snapshot: the value the server holds. */
  baseline: Local;
  /** Loading = first GET hasn't resolved yet. */
  loading: boolean;
  /** @deprecated Read `loadError` and render <ErrorState error={loadError}>.
   *  The plain sentence of a failed first GET (non-401), for callers that
   *  still print a string. */
  error: string | null;
  /** The error value itself, for <ErrorState error=…> (plain sentence + Details). */
  loadError: unknown;
  /** ApplyDialog state — pass directly to <ApplyDialog /> props. */
  applyOpen: boolean;
  applyResponse: SectionApplyResponse | null;
  applying: boolean;
  /**
   * The exact wire body captured at validate time (§F5). Non-null only
   * while the ApplyDialog is open. Consumers that render a body-derived
   * <ApplyDialog summary={...}> read this so the summary reflects the
   * validated payload, not later edits made under the dialog.
   */
  pendingBody: Wire | null;
  /** Leaves that both this tab and the server changed, in the open review. */
  conflicts: Conflict[];
  /** The operator ticked "overwrite the values that changed on the server". */
  overwrite: boolean;
  setOverwrite: (on: boolean) => void;
  /** Take the server value of every conflicted leaf, then review again. */
  takeServerValues: () => Promise<void>;
  /** The conflict props of <ApplyDialog>. */
  conflictProps: ConflictProps;
  /** Opens the read → merge → validate → dialog flow. */
  runApply: () => Promise<void>;
  /** Close the dialog without persisting. */
  cancelApply: () => void;
  /**
   * PUT the snapshot the dialog was showing. Resolves `true` only when the
   * PUT succeeded and the snapshot was marked applied; `false` on a failed
   * PUT, a network/server error, or a conflict that is not ticked (the edits
   * stay dirty). Callers that sequence further work on success (e.g. the
   * Jobs panel's sequential apply queue) must check the result.
   */
  confirmApply: () => Promise<boolean>;
  /** Manually re-fetch the section (rare — useful when external state changes). */
  refresh: () => Promise<void>;
  /**
   * Re-read server truth after a change that THIS tab applied through
   * another request (a one-shot PUT of the same section): the staged edits
   * merge onto the new read. `refresh` would drop them.
   */
  rebase: () => Promise<void>;
}

export function useSectionEditor<Wire, Local = Wire>(
  opts: UseSectionEditorOptions<Wire, Local>
): UseSectionEditorResult<Local, Wire> {
  const { section, dirtyKey = section, initial, onSessionExpired, pick, toPayload, noun = section, merge } = opts;

  const [loading, setLoading] = useState(true);
  const [error, setError] = useState<string | null>(null);
  const [loadError, setLoadError] = useState<unknown>(null);
  const queryClient = useQueryClient();
  const { value, isDirty, baseline, setValue, discard, markApplied, resetWith, adopt, latest, snapshot } = useDirtySection<Local>(dirtyKey, initial);

  // `initial` / `pick` / `merge` are *expected* stable across renders, but
  // `refresh` must NOT carry them as deps: re-creating `refresh` re-fires the
  // mount effect and re-fetches the section, which would clobber a dirty form.
  // Mirror them into refs so the callbacks read the current versions.
  const initialRef = useRef(initial);
  const pickRef = useRef(pick);
  const toPayloadRef = useRef(toPayload);
  const mergeRef = useRef(merge);
  const resetWithRef = useRef(resetWith);
  useEffect(() => {
    initialRef.current = initial;
    pickRef.current = pick;
    toPayloadRef.current = toPayload;
    mergeRef.current = merge;
    resetWithRef.current = resetWith;
  });

  // Apply-dialog state. `pendingBody` is the exact body that went to the
  // dry run, so confirmApply PUTs what the user saw (§F5).
  const [applyOpen, setApplyOpen] = useState(false);
  const [applyResponse, setApplyResponse] = useState<SectionApplyResponse | null>(null);
  const [pendingBody, setPendingBody] = useState<Wire | null>(null);
  const [conflicts, setConflicts] = useState<Conflict[]>([]);
  const [notApplied, setNotApplied] = useState<string[]>([]);
  // THE home of the not-applied lines: they add up, and only Cancel, a successful apply or a notice clears them.
  const droppedRef = useRef<string[]>([]);
  const addDropped = useCallback((lines: string[]) => {
    droppedRef.current = [...new Set([...droppedRef.current, ...lines])];
    setNotApplied(droppedRef.current);
  }, []);
  const endDropped = useCallback(() => {
    droppedRef.current = [];
    setNotApplied([]);
  }, []);
  const [overwrite, setOverwrite] = useState(false);
  // The read that `pendingBody` was built against: the PUT sends its version.
  const pendingRead = useRef<SectionRead<Wire> | null>(null);
  // The storage rows confirmed at the review: the PUT sends the same confirmations.
  const pendingConfirm = useRef<ConfirmHeaders | undefined>(undefined);
  // The local value `pendingBody` was built from: after the PUT it becomes
  // the snapshot, so an edit made under the dialog stays dirty.
  const pendingLocalRef = useRef<Local | null>(null);
  const [applying, setApplying] = useState(false);

  const toLocal = useCallback((body: Wire): Local => {
    const currentPick = pickRef.current;
    // Caller converts wire → local outright (subset OR shape-change).
    if (currentPick) return currentPick(body);
    // Full-body edit path: local === wire. Merge incoming into the initial
    // so absent fields keep their form defaults (a bare `{}` on a fresh
    // install).
    return {
      ...(initialRef.current as unknown as object),
      ...(body as unknown as object),
    } as Local;
  }, []);

  const refresh = useCallback(async () => {
    try {
      setLoading(true);
      const read = await getSectionVersioned<Wire>(section);
      resetWithRef.current(toLocal(read.body));
      endDropped();
      setError(null);
      setLoadError(null);
    } catch (e) {
      if (isSessionExpired(e)) {
        onSessionExpired?.();
        return;
      }
      setError(plainError(e, `The proxy could not load the ${noun} settings. Try again.`).text);
      setLoadError(e);
    } finally {
      setLoading(false);
    }
    // `initial` / `resetWith` / `pick` are read via refs (see above) so they
    // stay current without forcing a refetch on every render — hence they're
    // legitimately absent from the dep list.
  }, [section, onSessionExpired, noun, toLocal, endDropped]);

  // A thrown-away draft takes its not-applied lines with it.
  const discardDraft = useCallback(() => {
    discard();
    endDropped();
  }, [discard, endDropped]);

  /** Merge the draft as typed so far (rendered or not) onto `server`. */
  const rebaseOnto = useCallback(
    (server: Local, prefer: 'mine' | 'server' = 'mine') => {
      const res = threeWay(latest(), snapshot(), server, mergeRef.current, prefer);
      adopt(res.base, res.merged);
      return res;
    },
    [adopt, latest, snapshot]
  );

  // Re-read server truth after an apply WITHOUT the refresh() reset: the
  // form stays mounted and staged edits merge onto the new read.
  const rebaseAfterApply = useCallback(async () => {
    try {
      const read = await getSectionVersioned<Wire>(section);
      rebaseOnto(toLocal(read.body));
    } catch (e) {
      // The apply itself succeeded; the snapshot is already the sent value.
      if (isSessionExpired(e)) onSessionExpired?.();
    }
  }, [section, onSessionExpired, rebaseOnto, toLocal]);

  useEffect(() => {
    void refresh();
  }, [refresh]);

  const buildPayload = useCallback(
    (v: Local, read: Wire): Wire => {
      const make = toPayloadRef.current;
      return make ? make(v, read) : (v as unknown as Wire);
    },
    []
  );

  const closeReview = useCallback(() => {
    setApplyOpen(false);
    setPendingBody(null);
    pendingRead.current = null;
    setConflicts([]);
    setOverwrite(false);
  }, []);

  const openConflictRef = useRef<() => void>(() => undefined);

  const runApply = useCallback(async () => {
    // A clean editor has nothing to review. Without this guard a stray
    // trigger (a hidden bar's button, a sibling editor's shortcut) opened a
    // "0 changes" dialog for the wrong section.
    // No review opens: the dropped list changes get a notice of their own.
    const noticeDropped = () => {
      const dropped = droppedRef.current;
      if (dropped.length === 0) return false;
      Modal.warning({ title: 'Some of your list changes are not applied', content: createElement('ul', null, dropped.map((t) => createElement('li', { key: t }, t))) });
      endDropped();
      return true;
    };
    if (jsonEq(latest(), snapshot())) {
      noticeDropped();
      return;
    }
    // An expired session is handled below us: adminFetch asks to sign in
    // again and re-sends the same request (sessionRelogin.ts).
    try {
      const read = await getSectionVersioned<Wire>(section);
      const res = rebaseOnto(toLocal(read.body));
      if (jsonEq(res.merged, res.base)) {
        closeReview();
        if (!noticeDropped()) message.info('The server already holds these values: there is nothing to apply.');
        return;
      }
      const body = buildPayload(res.merged, read.body);
      const { answer: resp, confirm, cancelled } = await dryRunSection<Wire>(section, body, read);
      // The confirm host was closed: no review dialog, nothing to apply.
      if (cancelled) {
        noticeDropped();
        return;
      }
      pendingConfirm.current = confirm;
      pendingRead.current = read;
      pendingLocalRef.current = res.merged;
      setConflicts(res.conflicts);
      setOverwrite(false);
      setApplyResponse(resp);
      setPendingBody(body);
      setApplyOpen(true);
    } catch (e) {
      noticeDropped();
      if (e instanceof ConfigConflictError) {
        closeReview();
        openConflictRef.current();
        return;
      }
      message.error(plainError(e, 'The proxy could not check the changes. Try again.').text);
    }
  }, [section, buildPayload, rebaseOnto, toLocal, closeReview, latest, snapshot, endDropped]);

  const runApplyRef = useRef(runApply);
  useEffect(() => {
    runApplyRef.current = runApply;
  });

  const cancelApply = useCallback(() => {
    closeReview();
    endDropped();
  }, [closeReview, endDropped]);

  const takeServerValues = useCallback(async () => {
    const read = pendingRead.current;
    if (!read) return;
    const res = rebaseOnto(toLocal(read.body), 'server');
    closeReview();
    // A second answer adds to the lines of the first: those changes are gone from the draft too.
    addDropped(res.notApplied);
    await runApplyRef.current();
  }, [rebaseOnto, toLocal, closeReview, addDropped]);

  // Another tab or admin changed the section: keep the edits, and let the
  // operator reload or review them again (the review reads and merges again).
  const openConflict = useCallback(() => {
    const dialog = Modal.confirm({
      title: SECTION_CONFLICT_TITLE,
      content: createElement(
        Typography.Text,
        null,
        'Your edits are not applied, and they are still here. Review them against the new version (the next dialog shows what your apply changes now), or reload the section and lose your edits.'
      ),
      okText: 'Review my edits against the new version',
      cancelText: 'Keep editing',
      footer: (_, { OkBtn, CancelBtn }) =>
        createElement(
          AnswerFooter,
          null,
          createElement(CancelBtn),
          createElement(
            Button,
            {
              danger: true,
              onClick: () => {
                dialog.destroy();
                void refresh();
              },
            },
            'Reload (discard my edits)'
          ),
          createElement(OkBtn)
        ),
      onOk: async () => {
        await runApplyRef.current();
      },
    });
  }, [refresh]);
  useEffect(() => {
    openConflictRef.current = openConflict;
  });

  const confirmApply = useCallback(async (): Promise<boolean> => {
    const read = pendingRead.current;
    if (!pendingBody || !read) return false;
    // A value that another admin changed is written only after the operator ticks it.
    if (conflicts.length > 0 && !overwrite) return false;
    setApplying(true);
    try {
      // A 409 (stale version) goes to the conflict dialog below; a 401 is
      // handled (sign in again + retry) inside the admin fetch layer.
      const resp = await applySection<Wire>(queryClient, section, pendingBody, read, pendingConfirm.current);
      if (!resp.ok) {
        message.error(resp.error || 'Apply failed');
        return false;
      }
      const lost = persistFailureText(resp);
      if (lost) message.warning(lost, 10);
      else message.success(resp.persisted ? 'Applied and saved' : 'Applied');
      markApplied(pendingLocalRef.current ?? undefined);
      closeReview();
      endDropped();
      void rebaseAfterApply();
      return true;
    } catch (e) {
      closeReview();
      if (e instanceof ConfigConflictError) {
        openConflict();
        return false;
      }
      // Apply failed (network/server error). Close the dialog but do NOT
      // refresh() — refreshing would overwrite the user's still-dirty form
      // with server truth, silently discarding the edits they were trying to
      // save (including any made while the request was in-flight). Leave the
      // local edits intact so the operator can fix and retry.
      message.error(plainError(e, 'The proxy could not apply the changes. Your edits are still here; try again.').text);
      return false;
    } finally {
      setApplying(false);
    }
  }, [section, pendingBody, conflicts, overwrite, markApplied, rebaseAfterApply, queryClient, openConflict, closeReview, endDropped]);

  // ⌘S wiring: when dirty, ⌘S opens the read → merge → ApplyDialog sequence.
  // Registered under dirtyKey so ⌘S reaches the active panel, not all
  // siblings sharing the section.
  useApplyHandler(dirtyKey, runApply, isDirty);

  return {
    value,
    setValue,
    discard: discardDraft,
    isDirty,
    baseline,
    loading,
    error,
    loadError,
    applyOpen,
    applyResponse,
    applying,
    pendingBody,
    conflicts,
    overwrite,
    setOverwrite,
    takeServerValues,
    conflictProps: { conflicts, notApplied, overwrite, onOverwrite: setOverwrite, onUseServer: () => void takeServerValues() },
    runApply,
    cancelApply,
    confirmApply,
    refresh,
    rebase: rebaseAfterApply,
  };
}
