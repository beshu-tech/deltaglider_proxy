import { useCallback, useEffect, useMemo, useRef, type ReactNode } from 'react';
import '../kit/kit.css';
import './next.css';
import { ToastProvider } from '../kit/Toast';
import { useToast } from '../kit/toastContext';
import { parseSort, toObjectsUrl } from '../objectsUrl';
import { buildBrowserUrl } from '../urlState';
import { uploadBatchToast } from './uploadsView';
import { FrameContext } from './frameContext';
import type { NextUploads } from './useNextUploads';

/**
 * What every screen of the new interface shares, mounted once around them:
 * the toast region, so a result that ends on any screen shows once.
 */
export default function NextFrame({ uploads, navigate, children }: {
  /** The upload queue App owns. */
  uploads?: NextUploads;
  /** The app router's navigate (full URLs). */
  navigate: (url: string, opts?: { replace?: boolean }) => void;
  children: ReactNode;
}) {
  const listeners = useRef(new Set<(b: string, p: string) => void>());
  const onArrived = useCallback((l: (b: string, p: string) => void) => {
    listeners.current.add(l);
    return () => void listeners.current.delete(l);
  }, []);
  const frame = useMemo(() => ({ onArrived }), [onArrived]);
  const arrived = useCallback((b: string, p: string) => listeners.current.forEach((l) => l(b, p)), []);
  return (
    <ToastProvider>
      <BatchToasts uploads={uploads} navigate={navigate} arrived={arrived} />
      <FrameContext.Provider value={frame}>{children}</FrameContext.Provider>
    </ToastProvider>
  );
}

/** One toast when every file of a batch ended; the folder on screen refreshes. */
function BatchToasts({ uploads, navigate, arrived }: { uploads?: NextUploads; navigate: (url: string) => void; arrived: (b: string, p: string) => void }) {
  const toast = useToast();
  const latest = useRef({ toast, navigate, arrived });
  useEffect(() => {
    latest.current = { toast, navigate, arrived };
  });
  const queue = uploads?.queue;
  const batches = uploads?.batches;
  useEffect(() => {
    if (!queue || !batches) return;
    const byId = new Map(queue.map((i) => [i.id, i]));
    batches.current = batches.current.filter((b) => {
      const items = b.ids.flatMap((id) => byId.get(id) ?? []);
      if (items.some((i) => i.status === 'queued' || i.status === 'uploading' || i.status === 'completing')) return true;
      const { toast: show, navigate: go, arrived: refresh } = latest.current;
      const open = () => go(toObjectsUrl(buildBrowserUrl({ bucket: b.bucket, prefix: b.prefix }), parseSort(window.location.search)));
      const t = uploadBatchToast(items, open);
      if (t) show(t);
      if (items.some((i) => i.status === 'success')) refresh(b.bucket, b.prefix);
      return false;
    });
  }, [queue, batches]);
  return null;
}
