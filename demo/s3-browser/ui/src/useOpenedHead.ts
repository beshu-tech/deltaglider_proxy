import { useEffect, useRef, useState } from 'react';
import { headOpened, type ObjectHead } from './objectExists';
import { failureText } from './next/errorText';

/** What the one HEAD of an opened object learned: the head, a plain failure sentence, or "not there". */
export interface OpenedHead {
  head: ObjectHead | null;
  /** Why the HEAD failed (a refusal names its rule text); a failed HEAD has no `head`. */
  error: string | null;
  missing: boolean;
  loading: boolean;
}

const NONE: OpenedHead = { head: null, error: null, missing: false, loading: false };

/**
 * THE details HEAD of both UIs: one per opened object (and per `rev`, an overwrite), a failure as one plain sentence.
 * `seed` shows while the HEAD is in flight; a failed HEAD drops it, so no storage fact outlives the failure.
 */
export function useOpenedHead(
  object: { key: string; lastModified: string } | null,
  bucket: string,
  canList: boolean,
  enabled: boolean,
  seed: ObjectHead | null = null,
  rev = 0,
): OpenedHead {
  const [state, setState] = useState<OpenedHead>(NONE);
  const latest = useRef({ object, canList, seed });
  latest.current = { object, canList, seed };
  const key = object?.key;

  useEffect(() => {
    if (!key || !enabled) { setState(NONE); return; }
    const ctl = new AbortController();
    const { object: opened, canList: list, seed: first } = latest.current;
    setState({ head: first, error: null, missing: false, loading: true });
    headOpened({ key, lastModified: opened?.lastModified ?? '' }, bucket, list, ctl.signal)
      .then((h) => {
        if (ctl.signal.aborted) return;
        setState(h ? { head: h, error: null, missing: false, loading: false } : { head: null, error: null, missing: true, loading: false });
      })
      .catch((e: unknown) => {
        if (ctl.signal.aborted) return;
        setState({ head: null, error: failureText(e, 'The details cannot be read.'), missing: false, loading: false });
      });
    return () => ctl.abort();
  }, [key, bucket, enabled, rev]);

  return state;
}
