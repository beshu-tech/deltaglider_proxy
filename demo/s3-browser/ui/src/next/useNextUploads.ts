import { useCallback, useEffect, useMemo, useState } from 'react';
import useUploadQueue from '../useUploadQueue';

/** A file the pre-check refused: it never went out. */
export interface RefusedUpload {
  id: string;
  /** The path under the destination folder. */
  path: string;
  reason: string;
}

/**
 * The upload queue of the new interface. App owns it, so a switch to
 * Settings and back keeps the uploads; the page asks before it closes while
 * one runs.
 */
export function useNextUploads() {
  const queue = useUploadQueue('');
  const [refused, setRefused] = useState<RefusedUpload[]>([]);
  const { pendingCount, clearCompleted } = queue;

  useEffect(() => {
    if (pendingCount === 0) return;
    const ask = (e: BeforeUnloadEvent) => e.preventDefault();
    window.addEventListener('beforeunload', ask);
    return () => window.removeEventListener('beforeunload', ask);
  }, [pendingCount]);

  const refuse = useCallback((rows: RefusedUpload[]) => setRefused((r) => [...r, ...rows]), []);
  const removeRefused = useCallback((id: string) => setRefused((r) => r.filter((x) => x.id !== id)), []);
  const clearFinished = useCallback(() => {
    clearCompleted();
    setRefused([]);
  }, [clearCompleted]);

  return useMemo(() => ({ ...queue, refused, refuse, removeRefused, clearFinished }), [queue, refused, refuse, removeRefused, clearFinished]);
}

export type NextUploads = ReturnType<typeof useNextUploads>;
