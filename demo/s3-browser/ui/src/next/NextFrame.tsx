import { useCallback, useEffect, useMemo, useRef, useState, type ReactNode } from 'react';
import { useQueryClient } from '@tanstack/react-query';
import { RouterProvider } from 'react-aria-components';
import '../kit/kit.css';
import './next.css';
import { ToastProvider } from '../kit/Toast';
import { useToast } from '../kit/toastContext';
import { isFolderOnScreen, parseSort, toObjectsUrl } from '../objectsUrl';
import { buildBrowserUrl } from '../urlState';
import { anyOverlayOpen } from '../keyboard';
import { isApplePlatform } from '../platform';
import { isTextEntry, useRevealFocus } from '../kit/focus';
import { isGoToKey } from './shortcuts';
import { uploadBatchToast } from './uploadsView';
import type { WhoamiResponse } from '../adminApi';
import type { IdentitySummary } from '../identitySummary';
import { FrameContext } from './frameContext';
import GoToPalette from './GoToPalette';
import { NextProxyDownNotice } from './ProxyDownNotice';
import type { NextUploads } from './useNextUploads';
import { invalidateBucketTotals } from '../queries/bucketScans';

/**
 * What every screen of the new interface shares, mounted once around them: the toast
 * region, so a result that ends on any screen shows once, and Go To… with its keys.
 */
export default function NextFrame({ uploads, navigate, canAdmin = false, adminSession = false, includeOrigins = false, who = null, identity = null, notice, children }: {
  /** The upload queue App owns. */
  uploads?: NextUploads;
  /** The app router's navigate (full URLs). */
  navigate: (url: string, opts?: { replace?: boolean }) => void;
  /** Go To… lists the settings pages. */
  canAdmin?: boolean;
  /** Go To… also lists users and backends (asked for only while it is open). */
  adminSession?: boolean;
  /** The bucket listing asks for origins (the same request as the sidebar's). */
  includeOrigins?: boolean;
  /** Who is signed in: the main menu of every screen names them. */
  who?: IdentitySummary | null;
  /** Go To… offers Search Bucket… only where this account can list. */
  identity?: WhoamiResponse | null;
  /** A message from App (a sign-in that could not save its keys): one toast for each new `id`. */
  notice?: { id: number; title: string };
  children: ReactNode;
}) {
  const [goTo, setGoTo] = useState(false);
  useRevealFocus();
  const openGoTo = useCallback(() => setGoTo(true), []);
  const claimed = useRef<(() => void) | null>(null);
  const claimGoToKey = useCallback((handler: () => void) => {
    claimed.current = handler;
    return () => {
      if (claimed.current === handler) claimed.current = null;
    };
  }, []);
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (!isGoToKey(e, isApplePlatform(), isTextEntry(e.target))) return;
      // The browser's own Ctrl+K (Firefox: its search bar) never runs here.
      e.preventDefault();
      if (anyOverlayOpen()) return;
      if (claimed.current) claimed.current();
      else setGoTo(true);
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, []);
  const listeners = useRef(new Set<(b: string, p: string) => void>());
  const onArrived = useCallback((l: (b: string, p: string) => void) => {
    listeners.current.add(l);
    return () => void listeners.current.delete(l);
  }, []);
  const frame = useMemo(() => ({ onArrived, openGoTo, claimGoToKey, who }), [onArrived, openGoTo, claimGoToKey, who]);
  const arrived = useCallback((b: string, p: string) => listeners.current.forEach((l) => l(b, p)), []);
  return (
    <ToastProvider>
      <BatchToasts uploads={uploads} navigate={navigate} arrived={arrived} />
      <NoticeToast notice={notice} />
      <NextProxyDownNotice />
      <FrameContext.Provider value={frame}>{children}</FrameContext.Provider>
      {goTo && (
        <RouterProvider navigate={(to: string) => navigate(to)}>
          <GoToPalette canAdmin={canAdmin} adminSession={adminSession} includeOrigins={includeOrigins} identity={identity} onClose={() => setGoTo(false)} />
        </RouterProvider>
      )}
    </ToastProvider>
  );
}

/** One toast when every file of a batch ended; the folder on screen refreshes. */
function BatchToasts({ uploads, navigate, arrived }: { uploads?: NextUploads; navigate: (url: string) => void; arrived: (b: string, p: string) => void }) {
  const toast = useToast();
  const qc = useQueryClient();
  const latest = useRef({ toast, navigate, arrived });
  useEffect(() => {
    latest.current = { toast, navigate, arrived };
  });
  const queue = uploads?.queue;
  const batches = uploads?.batches;
  const tracked = uploads?.tracked;
  useEffect(() => {
    if (!queue || !batches) return;
    const byId = new Map(queue.map((i) => [i.id, i]));
    batches.current = batches.current.filter((b) => {
      const items = b.ids.flatMap((id) => byId.get(id) ?? []);
      // The queue reaches React in batches: a file it does not show yet has not ended.
      if (items.length < b.ids.length) return true;
      if (items.some((i) => i.status === 'queued' || i.status === 'uploading' || i.status === 'completing')) return true;
      const { toast: show, navigate: go, arrived: refresh } = latest.current;
      const open = () => go(toObjectsUrl(buildBrowserUrl({ bucket: b.bucket, prefix: b.prefix }), parseSort(window.location.search)));
      const t = uploadBatchToast(items, isFolderOnScreen(window.location.pathname, b.bucket, b.prefix) ? null : open, b.skipped);
      if (t) show(t);
      if (items.some((i) => i.status === 'success')) refresh(b.bucket, b.prefix);
      // A refused file may mean the quota changed too: the totals reload for any ended batch.
      invalidateBucketTotals(qc, b.bucket);
      return false;
    });
  }, [queue, batches, tracked, qc]);
  return null;
}

/** One toast for each new notice of App. */
function NoticeToast({ notice }: { notice?: { id: number; title: string } }) {
  const toast = useToast();
  const shown = useRef<number | null>(null);
  useEffect(() => {
    if (!notice || shown.current === notice.id) return;
    shown.current = notice.id;
    toast({ title: notice.title });
  }, [notice, toast]);
  return null;
}
