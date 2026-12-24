import { useState, useEffect, useCallback, useRef, useMemo } from 'react';
import { useQueryClient } from '@tanstack/react-query';
import { invalidateBucketTotals } from '../queries/bucketScans';
import { qk } from '../queries/keys';
import { listObjects, getBucket, setBucket, hasCredentials } from '../s3client';
import type { PrefixUsage } from '../adminApi';
import { virtualWritableChildren } from '../permissions';
import type { S3Object } from '../types';
import { mergeFirstPage } from '../listingRefresh';
import { useRecoveryEpoch } from '../backendRecovery';
import { isNoS3Keys, noS3KeysError } from '../errorHandling';

/** The listed folders plus the virtual ones (the same array when there are none). */
function withVirtualFolders(listed: string[], virtual: string[]): string[] {
  return virtual.length > 0 ? Array.from(new Set([...listed, ...virtual])) : listed;
}

interface ListingOptions {
  bucket: string;
  prefix: string;
  /** False while another view is shown: list nothing, no auto-refresh. */
  active: boolean;
  writablePrefixes: string[];
  /** Prune the selection to the fresh rows (called with every listing). */
  reconcile: (objects: S3Object[], folders: string[]) => void;
  /** Drop the selection (folder or bucket change, reconnect). */
  clearSelection: () => void;
}

/**
 * The raw listing of the current folder: load, 60 s auto-refresh (page 1
 * only), stale-response guard and the per-row storage facts.
 */
export function useObjectListing({
  bucket,
  prefix,
  active,
  writablePrefixes,
  reconcile,
  clearSelection,
}: ListingOptions) {
  const [refreshTrigger, setRefreshTrigger] = useState(0);
  const [objects, setObjects] = useState<S3Object[]>([]);
  // The folders the listing returned; the virtual ones are derived below.
  const [listedFolders, setListedFolders] = useState<string[]>([]);
  const [loading, setLoading] = useState(true);
  const [refreshing, setRefreshing] = useState(false);
  const [isTruncated, setIsTruncated] = useState(false);
  const [folderMarked, setFolderMarked] = useState(false);
  // When the shown rows after the first page were listed (a full listing
  // that went past page 1), or null: the status bar says how old they are.
  const [restListedAt, setRestListedAt] = useState<number | null>(null);
  const [connected, setConnected] = useState(hasCredentials());
  // The failure as thrown: the screen words it through plainError.
  const [error, setError] = useState<unknown>(null);
  const isInitialLoad = useRef(true);

  /** Clear objects, folders, head cache, and mark as initial load. */
  const resetBrowseState = useCallback(() => {
    setObjects([]);
    setListedFolders([]);
    setFolderMarked(false);
    setError(null);
    setRestListedAt(null);
    isInitialLoad.current = true;
    clearSelection();
  }, [clearSelection]);

  // The URL drives location: whenever bucket or prefix changes (folder nav,
  // bucket switch, Back/Forward, reload), reset transient browse state so stale
  // rows from the previous folder don't flash before the new listing arrives.
  useEffect(() => {
    resetBrowseState();
  }, [bucket, prefix, resetBrowseState]);

  /** Reload the listing only (each bulk batch; the tick lists page 1 only). */
  const refresh = useCallback(() => {
    setRefreshTrigger((k) => k + 1);
  }, []);
  // The next load lists the first page only and keeps the later pages it
  // already has (the 60 s auto-refresh). Every other load lists them all.
  const firstPageOnly = useRef(false);
  const objectsRef = useRef(objects);
  objectsRef.current = objects;
  const foldersRef = useRef(listedFolders);
  foldersRef.current = listedFolders;
  // Read at listing time: a new writablePrefixes (whoami resolving) must not list again.
  const writableRef = useRef(writablePrefixes);
  writableRef.current = writablePrefixes;

  // Sequence token for load(). Each call increments loadSeq; only the *latest*
  // load is allowed to commit results. This replaces the previous single-flight
  // guard, which silently dropped concurrent loads (e.g. fast prefix/bucket
  // changes), letting the older request commit stale data into state.
  const loadSeq = useRef(0);
  // The seq of the full listing in flight (0 = none). A first-page tick never
  // replaces it: the tick's rows after page 1 come from the listing before the
  // change, so a file uploaded onto page 2 would vanish until the next reload.
  const fullLoadSeq = useRef(0);
  // The seq of the listing in flight (0 = none): `removeObject` supersedes it.
  const inFlightSeq = useRef(0);
  const queryClient = useQueryClient();
  // Set by `reconnect`, which runs when the session has settled: before it, no keys only means that they are not restored yet.
  const keysSettled = useRef(false);

  const load = useCallback(() => {
    if (!hasCredentials()) {
      setConnected(false);
      setLoading(false);
      // Once the session settled with no keys, silence read as an empty bucket: say that it cannot list.
      if (keysSettled.current) setError((cur: unknown) => (isNoS3Keys(cur) ? cur : noS3KeysError()));
      return;
    }
    // Another view is shown: list nothing. The URL bucket is '' there, so
    // the fallback below used to list the last bucket's root every 60 s on
    // Settings. The listing reloads when the browser view comes back.
    if (!active) {
      setLoading(false);
      setRefreshing(false);
      return;
    }
    // Don't load if no bucket is selected yet — the Sidebar will set the initial
    // bucket and trigger a refresh. Without this guard, reconnect() fires a load
    // with an empty bucket before the Sidebar mounts, producing a false "No objects"
    // state that flashes before the real content appears.
    // DO NOT REMOVE: this prevents a race between reconnect() and Sidebar mount.
    // The URL bucket is a real input (and a dep): a bucket switch reloads by
    // design. listObjects() reads the s3client's module bucket, so sync it here
    // rather than rely on the setBucket effect having run first.
    const listBucket = bucket || getBucket();
    if (listBucket && listBucket !== getBucket()) setBucket(listBucket);
    if (!listBucket) {
      setLoading(false);
      setRefreshing(false);
      setConnected(true);
      return;
    }
    // A first listing of the folder lists everything, also on a tick.
    const pageOne = firstPageOnly.current && !isInitialLoad.current;
    firstPageOnly.current = false;
    // A full listing in flight is newer than the tick: skip the tick.
    if (pageOne && fullLoadSeq.current !== 0) return;
    const seq = ++loadSeq.current;
    fullLoadSeq.current = pageOne ? 0 : seq;
    inFlightSeq.current = seq;

    // On initial load or prefix/bucket change, show full loading spinner.
    // On background refresh, show subtle refreshing indicator.
    if (isInitialLoad.current) {
      setLoading(true);
    } else {
      setRefreshing(true);
    }

    // A tick is one attempt: a backend that is down answers the next tick, not three retries.
    listObjects(listBucket, prefix, pageOne ? 1 : undefined, pageOne)
      .then((listing) => {
        if (seq !== loadSeq.current) return; // stale response — newer load in flight
        const { objects: objs, folders: dirs } = pageOne
          ? mergeFirstPage({ objects: objectsRef.current, folders: foldersRef.current }, listing)
          : listing;
        if (!pageOne) {
          setIsTruncated(listing.isTruncated);
          setRestListedAt((listing.pages ?? 1) > 1 ? Date.now() : null);
        } else if (listing.continuesAfter === undefined) {
          // The folder fits one page now: the page replaced everything.
          setIsTruncated(false);
          setRestListedAt(null);
        }
        setObjects(objs);
        setListedFolders(dirs);
        setFolderMarked(listing.folderMarked === true);
        setConnected(true);
        setError(null);
        reconcile(objs, withVirtualFolders(dirs, virtualWritableChildren(prefix, dirs, writableRef.current)));
        // Every browser mutation (upload, delete, copy/move, new folder) ends
        // in a reload, so this is the one place the TopBar size/count pill
        // learns the bucket changed — it has no other trigger to refetch.
        invalidateBucketTotals(queryClient, listBucket);
      })
      .catch((err) => {
        if (seq !== loadSeq.current) return; // stale error — drop silently
        // Keep stale data on error instead of clearing
        setError(err ?? new Error('The proxy could not list the objects.'));
        setConnected(false);
      })
      .finally(() => {
        if (seq !== loadSeq.current) return; // stale settle — newer load owns the spinners
        fullLoadSeq.current = 0;
        inFlightSeq.current = 0;
        isInitialLoad.current = false;
        setLoading(false);
        setRefreshing(false);
      });
  }, [active, bucket, prefix, reconcile, queryClient]);

  useEffect(load, [load, refreshTrigger]);

  // A failed listing is read again the moment a backend answers again (not at the next tick).
  const epoch = useRecoveryEpoch();
  const seenEpoch = useRef(epoch);
  const failed = error !== null;
  useEffect(() => {
    if (seenEpoch.current === epoch) return;
    seenEpoch.current = epoch;
    if (failed) refresh();
  }, [epoch, failed, refresh]);

  // Folders the user can write below but that hold no object yet: derived, so
  // whoami resolving after the listing adds them without a second LIST.
  const virtualFolders = useMemo(
    () => virtualWritableChildren(prefix, listedFolders, writablePrefixes),
    [prefix, listedFolders, writablePrefixes],
  );
  const folders = useMemo(() => withVirtualFolders(listedFolders, virtualFolders), [listedFolders, virtualFolders]);

  // Smart auto-refresh: 60s interval, only on the browser view, skip when tab
  // is hidden. A tick missed while hidden runs as soon as the tab shows again.
  useEffect(() => {
    if (!active) return;
    let missed = false;
    const tick = () => {
      firstPageOnly.current = true;
      refresh();
    };
    const id = setInterval(() => {
      if (document.hidden) {
        missed = true;
        return;
      }
      tick();
    }, 60000);
    const onVisible = () => {
      if (document.hidden || !missed) return;
      missed = false;
      tick();
    };
    document.addEventListener('visibilitychange', onVisible);
    return () => {
      clearInterval(id);
      document.removeEventListener('visibilitychange', onVisible);
    };
  }, [refresh, active]);

  // The storage facts of each row, from the listing (`metadata=true`): no
  // HEAD per row. A row the listing has no facts for gets an empty entry, so
  // the table shows the neutral tag instead of waiting for facts.
  const headCache = useMemo(() => {
    const cache: Record<string, { storageType?: string; storedSize?: number }> = {};
    for (const o of objects) cache[o.key] = { storageType: o.storageType, storedSize: o.storedSize };
    return cache;
  }, [objects]);

  /**
   * After a single delete (the inspector): drop the row and take it off the
   * bucket's size/count pill, with no new listing. The 60 s refresh
   * reconciles both with the backend.
   *
   * A listing in flight may have read the folder before the DELETE: its
   * answer would put the row back until the next tick. List again instead;
   * the newer load drops the older answer (loadSeq).
   */
  const removeObject = useCallback((key: string) => {
    const gone = objectsRef.current.find((o) => o.key === key);
    if (!gone) return;
    if (inFlightSeq.current !== 0) refresh();
    const rest = objectsRef.current.filter((o) => o.key !== key);
    setObjects(rest);
    reconcile(rest, folders);
    const listBucket = bucket || getBucket();
    queryClient.setQueryData<PrefixUsage | null>(qk.bucketUsage(listBucket), (usage) =>
      usage?.object_count != null && usage.logical_bytes != null && usage.stored_bytes != null
        ? {
            ...usage,
            object_count: Math.max(0, usage.object_count - 1),
            logical_bytes: Math.max(0, usage.logical_bytes - gone.size),
            stored_bytes: Math.max(0, usage.stored_bytes - (gone.storedSize ?? gone.size)),
          }
        : usage,
    );
  }, [bucket, folders, queryClient, reconcile, refresh]);

  const reconnect = useCallback(() => {
    keysSettled.current = true;
    resetBrowseState();
    setConnected(hasCredentials());
    setRefreshTrigger((k) => k + 1);
  }, [resetBrowseState]);

  return {
    objects,
    folders,
    virtualFolders,
    loading,
    refreshing,
    isTruncated,
    folderMarked,
    restListedAt,
    headCache,
    connected,
    error,
    refresh,
    reconnect,
    removeObject,
  };
}
