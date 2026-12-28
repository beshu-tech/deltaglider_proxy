import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import useUploadQueue from '../useUploadQueue';

/** A file the pre-check refused: it never went out. */
export interface RefusedUpload {
  id: string;
  /** The path under the destination folder. */
  path: string;
  reason: string;
  /** An empty folder of a drop: it holds no file to refuse. */
  emptyFolder?: true;
}

/** Files sent together into one folder: one toast when all of them end. */
export interface UploadBatch {
  ids: string[];
  bucket: string;
  /** '' or ends with '/'. */
  prefix: string;
  /** Files of the same request that were left out because the object exists. */
  skipped: number;
}

/**
 * The upload queue of the new interface. App owns it, so a switch to
 * Settings and back keeps the uploads; the page asks before it closes while
 * one runs.
 */
export function useNextUploads() {
  const queue = useUploadQueue('');
  const [refused, setRefused] = useState<RefusedUpload[]>([]);
  // Files the user chose to leave out (Skip Existing): listed like the refused ones, never queued.
  const [skipped, setSkipped] = useState<RefusedUpload[]>([]);
  const { pendingCount, clearCompleted } = queue;

  useEffect(() => {
    if (pendingCount === 0) return;
    const ask = (e: BeforeUnloadEvent) => e.preventDefault();
    window.addEventListener('beforeunload', ask);
    return () => window.removeEventListener('beforeunload', ask);
  }, [pendingCount]);

  // Read and pruned by NextFrame, which shows the toast on any screen of the new interface.
  const batches = useRef<UploadBatch[]>([]);
  const track = useCallback((b: UploadBatch) => {
    batches.current.push(b);
  }, []);
  // A batch whose files all ended before it was tracked: no queue change follows, so `tracked` makes the reader look again.
  const [tracked, setTracked] = useState(0);
  const trackSettled = useCallback((b: UploadBatch) => {
    batches.current.push(b);
    setTracked((n) => n + 1);
  }, []);

  // Files whose write answered "this name exists" and whose question is not answered yet: no failure to show.
  const [awaiting, setAwaiting] = useState<ReadonlySet<string>>(new Set());
  const holdForAnswer = useCallback((ids: string[]) => setAwaiting((s) => new Set([...s, ...ids])), []);
  const releaseAnswer = useCallback((ids: string[]) => setAwaiting((s) => new Set([...s].filter((id) => !ids.includes(id)))), []);

  const refuse = useCallback((rows: RefusedUpload[]) => setRefused((r) => [...r, ...rows]), []);
  const removeRefused = useCallback((id: string) => setRefused((r) => r.filter((x) => x.id !== id)), []);
  const skip = useCallback((rows: RefusedUpload[]) => setSkipped((r) => [...r, ...rows]), []);
  const removeSkipped = useCallback((id: string) => setSkipped((r) => r.filter((x) => x.id !== id)), []);
  const clearFinished = useCallback(() => {
    clearCompleted();
    setRefused([]);
    setSkipped([]);
  }, [clearCompleted]);

  return useMemo(
    () => ({ ...queue, refused, refuse, removeRefused, skipped, skip, removeSkipped, clearFinished, batches, track, trackSettled, tracked, awaiting, holdForAnswer, releaseAnswer }),
    [queue, refused, refuse, removeRefused, skipped, skip, removeSkipped, clearFinished, track, trackSettled, tracked, awaiting, holdForAnswer, releaseAnswer],
  );
}

export type NextUploads = ReturnType<typeof useNextUploads>;
