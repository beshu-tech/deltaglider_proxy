import { confirmDialog } from './confirmDialog';
import { useState, useEffect, useCallback, useRef } from 'react';
import { getDirtySections } from './useDirtySection';
import { isClassicSearch, withParams } from './nextUi';
import { closeTopOverlay, hasOpenOverlay } from './kit/overlayStack';
import { holdsUnsavedInput, pendingDropQuestion, pendingLeaveQuestion } from './leaveGuard';
import {
  BASE,
  isAdminPageLeave,
  parseViewLocation,
  parseBrowserLocation,
  type View,
  type BrowserLocation,
} from './urlState';

/**
 * The full app location derived from `window.location`. `view` / `subPath`
 * drive the top-level view switch (admin/docs/upload) exactly as the
 * old inline `usePathRouter` did; `browser` carries the bucket-browser state
 * (bucket / prefix / q / object) parsed from the path + query string;
 * `search` exposes the raw query string for non-browser views (admin deep-
 * links like `?job=…&tab=…`).
 */
interface UrlLocation {
  view: View;
  subPath: string;
  browser: BrowserLocation;
  /** Raw query string (with leading `?`) for non-browser views. */
  search: string;
}

function readLocation(): UrlLocation {
  const { view, subPath } = parseViewLocation(window.location.pathname);
  const browser = parseBrowserLocation(window.location.pathname, window.location.search);
  return { view, subPath, browser, search: window.location.search };
}

/** A move inside a tab that asked for the classic interface keeps `ui=classic`; `ui=next` is never carried, it is a choice of its own link. */
function carryClassicFlag(fromUrl: string, toUrl: string): string {
  const q = (u: string) => new URLSearchParams(u.includes('?') ? u.slice(u.indexOf('?') + 1).split('#')[0] : '');
  if (toUrl.includes('#') || q(toUrl).has('ui') || !isClassicSearch(`?${q(fromUrl)}`)) return toUrl;
  return withParams(toUrl, { ui: 'classic' });
}

function currentUrl(): string {
  return window.location.pathname + window.location.search + window.location.hash;
}

/**
 * THE unsaved-edits gate for every SPA navigation. Leaving an admin page
 * unmounts its panels, and an unmounting panel drops its dirty mark together
 * with the edits; `beforeunload` does not fire for pushState. So when the move
 * leaves the admin page (`isAdminPageLeave`) and any section is dirty, ask.
 * Returns true when the navigation may proceed.
 *
 * Covered, because every one of them goes through `navigate` or popstate:
 * sidebar + mobile drawer, the ⌘K palette (nav + "Back to Browser" + "Setup
 * wizard"), the header Back, Settings/Docs shortcuts and account-menu links,
 * in-panel links (user → group, admission → buckets), the session-expiry
 * redirect, and browser Back/Forward. NOT covered: full page loads (reload,
 * OAuth redirects, `<a href>`), which `beforeunload` already guards.
 */
function confirmLeave(fromUrl: string, toUrl: string): Promise<boolean> | true {
  // A page that holds something it cannot show again (a one-time secret) asks in its own UI.
  const pageQuestion = pendingLeaveQuestion();
  if (pageQuestion) return pageQuestion;
  if (!isAdminPageLeave(fromUrl, toUrl)) return true;
  return dirtySectionsQuestion() ?? true;
}

function dirtySectionsQuestion(): Promise<boolean> | null {
  const dirty = [...getDirtySections()];
  if (dirty.length === 0) return null;
  return confirmDialog({
    title: 'Leave this page and discard your changes?',
    content: `You have unsaved changes (${dirty.join(', ')}).`,
    okText: 'Leave and discard',
    cancelText: 'Stay',
    danger: true,
  });
}

let askingDrop: Promise<boolean> | null = null;

/** True when a session end would drop typed input or an unsaved section. */
export function hasEditsToDrop(): boolean {
  return holdsUnsavedInput() || getDirtySections().size > 0;
}

/**
 * THE question before the page itself goes away (sign out, an expired session): any open dialog or
 * form with changed input asks once. Concurrent callers share one question.
 */
export function askBeforeDroppingEdits(): Promise<boolean> {
  if (!askingDrop) {
    const q = pendingLeaveQuestion() ?? pendingDropQuestion() ?? dirtySectionsQuestion() ?? Promise.resolve(true);
    askingDrop = q.finally(() => {
      askingDrop = null;
    });
  }
  return askingDrop;
}

interface UrlRouter extends UrlLocation {
  /**
   * Low-level navigation. `url` is a full BASE-prefixed path (+ optional query),
   * as produced by `buildBrowserUrl` / `buildViewUrl`. Pushes a history entry by
   * default; pass `{ replace: true }` to swap the current entry instead (used for
   * the debounced `?q=` filter so typing doesn't spam history). Stable identity
   * (`useCallback([])`) so it can sit in consumer dependency arrays without
   * cascading re-renders. A move that would discard unsaved admin edits asks
   * first (`confirmLeave`) and does nothing when the operator cancels.
   */
  navigate: (url: string, opts?: { replace?: boolean; asked?: boolean }) => void;
}

/**
 * Owns the pushState/popstate lifecycle for the whole SPA and exposes the
 * current location (re-derived from `window.location` on every navigation and
 * on Back/Forward). Built on the pure helpers in `urlState.ts`.
 *
 * Carries over verbatim from the old inline `usePathRouter`:
 *  - the legacy `#/...` hash → path redirect on mount.
 *
 * NOTE: the old `skipNext` guard (armed on pushState so our own navigation
 * wouldn't double-handle via popstate) has been removed — pushState and
 * replaceState never emit popstate, so the flag sat armed and swallowed the
 * first real Back press.  Removing it fixes the "first Back does nothing"
 * bug without any downside.
 */
export function useUrlRouter(): UrlRouter {
  const [location, setLocation] = useState<UrlLocation>(readLocation);
  // The URL the app last rendered. Browser Back/Forward has already changed
  // window.location by the time popstate fires; this is where to return to
  // when the operator cancels the leave.
  const committedUrl = useRef(currentUrl());

  // Redirect old hash-based URLs on first load (carried over verbatim).
  useEffect(() => {
    if (window.location.hash.startsWith('#/')) {
      const oldPath = window.location.hash.slice(1); // e.g., "/admin/users"
      window.history.replaceState(null, '', BASE + oldPath.replace(/^\//, ''));
      committedUrl.current = currentUrl();
      setLocation(readLocation());
    }
  }, []);

  const navigate = useCallback((url: string, opts?: { replace?: boolean; asked?: boolean }) => {
    // `url` is already BASE-prefixed by build*Url; tolerate a missing BASE.
    const base = url.startsWith(BASE)
      ? url
      : BASE + url.replace(/^\//, '');
    const fullPath = carryClassicFlag(currentUrl(), base);
    if (currentUrl() === fullPath) {
      return;
    }
    const go = () => {
      if (opts?.replace) {
        window.history.replaceState(null, '', fullPath);
      } else {
        window.history.pushState(null, '', fullPath);
      }
      committedUrl.current = currentUrl();
      setLocation(readLocation());
    };
    // `asked`: the caller put the discard question already (sign out), so it is not put twice.
    const ok = opts?.asked ? true : confirmLeave(currentUrl(), fullPath);
    if (ok === true) go();
    else void ok.then((yes) => { if (yes) go(); });
  }, []);

  useEffect(() => {
    const onPopState = () => {
      const target = currentUrl();
      // The same URL is a modal's own history entry (useBackClosesModal): the page is not left.
      if (target === committedUrl.current) return;
      // Back with a dialog open closes it and stays on the page. The press is undone first, so a close that changes the URL acts on the page's entry.
      if (hasOpenOverlay()) {
        window.history.pushState(null, '', committedUrl.current);
        closeTopOverlay();
        return;
      }
      const ok = confirmLeave(committedUrl.current, target);
      if (ok === true) {
        committedUrl.current = target;
        setLocation(readLocation());
        return;
      }
      // The browser already moved. Put the page's URL back at once (a new
      // entry; the direction of the Back/Forward press is unknown) and keep
      // rendering the page, so the panel and its edits stay mounted while
      // the dialog asks. On "Leave", go to where the press was going.
      window.history.pushState(null, '', committedUrl.current);
      void ok.then((yes) => {
        if (!yes) return;
        window.history.pushState(null, '', target);
        committedUrl.current = target;
        setLocation(readLocation());
      });
    };
    window.addEventListener('popstate', onPopState);
    return () => window.removeEventListener('popstate', onPopState);
  }, []);

  return {
    view: location.view,
    subPath: location.subPath,
    browser: location.browser,
    search: location.search,
    navigate,
  };
}
