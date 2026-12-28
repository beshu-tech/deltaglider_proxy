/**
 * useDirtySection — dirty-state coordination hook.
 *
 * Each config section panel calls this hook with its current form
 * state + last-applied state. Returns:
 *
 *   - `isDirty` — drives the sidebar amber dot and right-rail Apply /
 *     Discard buttons.
 *   - `discard()` — resets the form to the applied snapshot.
 *
 * Also:
 *   - Sets the browser tab title prefix (`● `) when any section is
 *     dirty, so the operator sees a quick visual cue outside the UI
 *     itself (§5.2 of the admin UI revamp plan).
 *   - Registers a `beforeunload` handler that prompts on page close
 *     when any section is dirty.
 *
 * ## Cross-section dirty state
 *
 * A module-level **refcount Map** (`SectionName` -> number of
 * currently-mounted dirty panels for that section) tracks which
 * sections are dirty. Wave 5 introduces multiple panels under the
 * same SectionName (`access/credentials`, `access/users`,
 * `access/groups`, `access/ext-auth`) so the earlier Set-based
 * design would clobber siblings: one panel unmount would `delete`
 * the `access` bit even though another sibling still carries
 * dirty state. Refcounting is the minimum correct primitive.
 *
 * Consumers that want the set of dirty sections call
 * [`getDirtySections`] — returns a snapshot Set derived from the
 * refcount map.
 */
import { useCallback, useEffect, useReducer, useRef, useState } from 'react';

/**
 * The key a panel registers its dirty/apply state under. This is DECOUPLED
 * from the server `SectionName` on purpose: multiple panels live under one
 * server section (e.g. all of Storage's sub-panels PUT the `storage` section),
 * but each must light its OWN sidebar dot — not all siblings. So the dirty key
 * is the panel's nav path (`storage/lifecycle`, `storage/buckets`, …) while the
 * server PUT still targets the coarse `SectionName`. Defaults to the
 * `SectionName` when a panel doesn't override it (single-panel sections).
 */
type DirtyKey = string;

// Module singletons. Section panels mount concurrently in the new
// nav; we need the dirty state to live outside any one component.
const dirtyCounts = new Map<DirtyKey, number>();
const dirtyListeners = new Set<() => void>();

function notifyDirtyListeners() {
  for (const l of dirtyListeners) l();
}

/** Increment the dirty refcount for a key. */
function addDirty(key: DirtyKey): void {
  dirtyCounts.set(key, (dirtyCounts.get(key) ?? 0) + 1);
}

/** Decrement the dirty refcount; remove the key when it reaches 0. */
function removeDirty(key: DirtyKey): void {
  const n = dirtyCounts.get(key) ?? 0;
  if (n <= 1) {
    dirtyCounts.delete(key);
  } else {
    dirtyCounts.set(key, n - 1);
  }
}

/** Subscribe to global dirty-state changes. The Sidebar uses this to
 *  render the amber dot on each section entry. */
export function subscribeToDirtyState(listener: () => void): () => void {
  dirtyListeners.add(listener);
  return () => {
    dirtyListeners.delete(listener);
  };
}

/** Snapshot the current dirty keys — derived from the refcount Map,
 *  filtering out entries at zero. Used by components outside a section
 *  panel to render indicators (sidebar dot, tab title). Keys are the
 *  per-panel dirty keys (nav paths), not coarse SectionNames. */
export function getDirtySections(): Set<DirtyKey> {
  return new Set(dirtyCounts.keys());
}

// ---------------------------------------------------------------
// ⌘S apply-dispatcher (Wave 10.1 §10.3)
// ---------------------------------------------------------------
// Each section panel registers a `requestApply` callback; the
// AdminPage keydown listener calls `requestApplyCurrent(section)`
// when the operator presses ⌘S. One section can have multiple
// sibling panels (e.g. access/{credentials,users,groups,ext-auth})
// — we dispatch to the *most-recently-mounted* handler for that
// section, which is the one the operator is actively looking at
// (Wave 5's master-detail pattern means only one sibling is
// visible at a time).
type ApplyHandler = () => void;
const applyHandlers = new Map<DirtyKey, ApplyHandler[]>();

/**
 * Register an apply handler for a section. Returns a cleanup fn
 * that the caller must invoke on unmount.
 *
 * Handlers are kept in a stack so the most-recently-mounted panel
 * wins on ⌘S. This matches the master-detail UX (only one sibling
 * visible) without requiring each panel to track whether it's
 * "active."
 */
function registerApplyHandler(
  key: DirtyKey,
  handler: ApplyHandler
): () => void {
  const stack = applyHandlers.get(key) ?? [];
  stack.push(handler);
  applyHandlers.set(key, stack);
  return () => {
    const s = applyHandlers.get(key);
    if (!s) return;
    const idx = s.indexOf(handler);
    if (idx >= 0) s.splice(idx, 1);
    if (s.length === 0) applyHandlers.delete(key);
  };
}

/**
 * Dispatch ⌘S to the topmost apply handler for a section. Returns
 * true if a handler ran (so the caller can `preventDefault` the
 * browser's "save page" dialog). Returns false when no handler is
 * registered (e.g. on Diagnostics pages) so the browser default
 * can proceed. Module-private — callers go through `requestApplyFirst`.
 */
function requestApplyCurrent(key: DirtyKey | null): boolean {
  if (!key) return false;
  const stack = applyHandlers.get(key);
  if (!stack || stack.length === 0) return false;
  const fn = stack[stack.length - 1];
  fn();
  return true;
}

/**
 * ⌘S for a MULTI-editor page (e.g. System stacks listener/caches/logging/sync,
 * each registering under its own dirtyKey only while dirty). Dispatch to the
 * first key with a live handler. Returns true if one ran. Without this a page
 * that has `dirtyKeys` but no single `applyKey` had a dead ⌘S.
 */
export function requestApplyFirst(keys: readonly DirtyKey[]): boolean {
  for (const key of keys) {
    if (requestApplyCurrent(key)) return true;
  }
  return false;
}

/**
 * React-hook sugar: register `handler` for a section, ref-stable
 * across renders so the dispatcher always reaches the latest
 * closure. Skipped when `enabled` is false — callers pass their
 * `isDirty` flag so a disabled Apply button can't be triggered
 * by ⌘S either.
 */
export function useApplyHandler(
  key: DirtyKey,
  handler: ApplyHandler,
  enabled: boolean
): void {
  const handlerRef = useRef(handler);
  handlerRef.current = handler;
  useEffect(() => {
    if (!enabled) return;
    return registerApplyHandler(key, () => handlerRef.current());
  }, [key, enabled]);
}

interface UseDirtySectionResult<T> {
  /** Current (editable) form state. */
  value: T;
  /** True when `value` differs from the last applied snapshot. */
  isDirty: boolean;
  /** The last applied snapshot (what the server holds). */
  baseline: T;
  /** Update the form state. Accepts a value or a functional updater
   *  (`prev => next`) so callers can mutate-by-id without closing over a
   *  stale snapshot of the current value. */
  setValue: (next: T | ((prev: T) => T)) => void;
  /** Revert to the snapshot. */
  discard: () => void;
  /** Reset the snapshot to `applied` (default: the current value) — call
   *  after a successful Apply with the value that was actually sent. */
  markApplied: (applied?: T) => void;
  /** Replace the snapshot outright (e.g. when the server resends new state). */
  resetWith: (next: T) => void;
  /** Move the snapshot to `base` and the value through `update` (a merge
   *  onto a new server read): an edit made meanwhile goes through `update` too. */
  /** Sets the snapshot to `base` and the value to `value` in one step. */
  adopt: (base: T, value: T) => void;
  /** The value with every write so far, rendered or not. */
  latest: () => T;
  /** The snapshot now (the ref, not the last render). */
  snapshot: () => T;
}

/**
 * Structural equality via JSON serialisation with a stable key
 * order. Good enough for the form-state shapes admin panels use
 * (plain objects / arrays / scalars).
 *
 * Key-order stability matters: the server's `serde_json` may
 * re-serialise object keys in a different order than the client's
 * literal, which would make a naïve `JSON.stringify(a) ===
 * JSON.stringify(b)` report `isDirty = true` forever after Apply
 * — the operator sees the Apply button stay active, re-applies,
 * and gets a confusing no-op loop. Sorting keys recursively
 * canonicalises both sides so equality is purely structural.
 *
 * Chokes on circular refs (we treat the throw as "different" so
 * the operator can't accidentally skip an Apply).
 */
export function jsonEq<T>(a: T, b: T): boolean {
  try {
    return stableStringify(a) === stableStringify(b);
  } catch {
    return false;
  }
}

/**
 * JSON.stringify that sorts object keys recursively so equal
 * values always serialise to the same byte sequence regardless of
 * the insertion order. Does not traverse into arrays (arrays are
 * order-significant by contract) — their elements are recursively
 * normalised but not reordered.
 */
function stableStringify(value: unknown): string {
  return JSON.stringify(value, (_key, v) => {
    if (v === null || typeof v !== 'object' || Array.isArray(v)) return v;
    const sorted: Record<string, unknown> = {};
    for (const k of Object.keys(v as Record<string, unknown>).sort()) {
      sorted[k] = (v as Record<string, unknown>)[k];
    }
    return sorted;
  });
}

/** Marks `key` dirty while `isDirty`: one effect, so a render that clears it also removes the mark. */
export function useDirtyMark(key: DirtyKey, isDirty: boolean): void {
  useEffect(() => {
    if (!isDirty) return;
    addDirty(key);
    notifyDirtyListeners();
    // The new interface mounts no AdminPage: a reload asks here too.
    const beforeUnload = (e: BeforeUnloadEvent) => {
      e.preventDefault();
      e.returnValue = '';
    };
    window.addEventListener('beforeunload', beforeUnload);
    return () => {
      removeDirty(key);
      notifyDirtyListeners();
      window.removeEventListener('beforeunload', beforeUnload);
    };
  }, [key, isDirty]);
}

export function useDirtySection<T>(
  key: DirtyKey,
  initial: T
): UseDirtySectionResult<T> {
  const [value, setValueState] = useState<T>(initial);
  const snapshotRef = useRef<T>(initial);
  // markApplied changes only the snapshot ref. Setting `value` to the same
  // reference is a React bail-out (no render), so it needs its own re-render.
  const [, forceRender] = useReducer((n: number) => n + 1, 0);
  // Every write lands here at once: a reader between a write and its render sees it.
  // A ref also keeps the callbacks stable (no re-created deps for `useEffect` consumers).
  const latestRef = useRef<T>(initial);
  const write = useCallback((next: T) => {
    latestRef.current = next;
    setValueState(next);
  }, []);

  const isDirty = !jsonEq(value, snapshotRef.current);

  // Keep the module-level set in sync so the Sidebar / tab title can
  // react to our dirty state. The effect fires on every isDirty flip.
  //
  // Refcounted: each dirty panel contributes +1 to the section's
  // count; unmount / isDirty-flips-to-false release the refcount.
  // The sidebar sees `dirty` when the count is > 0, so sibling
  // panels sharing a SectionName (Wave 5's 4 Access panels) each
  // maintain their own bit without clobbering the others'.
  useEffect(() => {
    if (!isDirty) {
      // Not dirty on this render; nothing to register for this
      // effect run. No cleanup either — the PREVIOUS effect run's
      // cleanup (if it was dirty) already removed the refcount.
      return;
    }
    addDirty(key);
    notifyDirtyListeners();
    return () => {
      removeDirty(key);
      notifyDirtyListeners();
    };
  }, [key, isDirty]);

  // All callbacks are `useCallback`'d with stable deps so panels
  // that put them in `useCallback` / `useEffect` dependency arrays
  // don't re-run on every parent render.
  const setValue = useCallback(
    (next: T | ((prev: T) => T)) => write(typeof next === 'function' ? (next as (prev: T) => T)(latestRef.current) : next),
    [write]
  );
  const discard = useCallback(() => write(snapshotRef.current), [write]);
  const markApplied = useCallback((applied?: T) => {
    snapshotRef.current = applied === undefined ? latestRef.current : applied;
    forceRender(); // recompute isDirty
  }, []);
  const resetWith = useCallback((next: T) => {
    snapshotRef.current = next;
    write(next);
  }, [write]);
  const adopt = useCallback((base: T, next: T) => {
    snapshotRef.current = base;
    write(next);
    forceRender(); // the value may stay put while the snapshot moved
  }, [write]);
  const latest = useCallback(() => latestRef.current, []);
  const snapshot = useCallback(() => snapshotRef.current, []);

  const baseline = snapshotRef.current;
  return { value, isDirty, baseline, setValue, discard, markApplied, resetWith, adopt, latest, snapshot };
}

/**
 * Global side-effect hook: tab title prefix + beforeunload prompt.
 * Mount once at the app root (AdminPage or higher). Idempotent —
 * calling in multiple places is OK; the module-level set is shared.
 */
export function useDirtyGlobalIndicators() {
  useEffect(() => {
    const originalTitle = document.title;

    const updateTitle = () => {
      if (dirtyCounts.size > 0) {
        if (!document.title.startsWith('● ')) {
          document.title = '● ' + document.title.replace(/^● /, '');
        }
      } else {
        document.title = document.title.replace(/^● /, '');
      }
    };
    const unsub = subscribeToDirtyState(updateTitle);
    updateTitle(); // initial

    const beforeUnload = (e: BeforeUnloadEvent) => {
      if (dirtyCounts.size > 0) {
        e.preventDefault();
        // `returnValue` is required for Chrome legacy.
        e.returnValue = 'You have unsaved config changes. Leave anyway?';
        return e.returnValue;
      }
    };
    window.addEventListener('beforeunload', beforeUnload);

    return () => {
      unsub();
      window.removeEventListener('beforeunload', beforeUnload);
      document.title = originalTitle;
    };
  }, []);
}
