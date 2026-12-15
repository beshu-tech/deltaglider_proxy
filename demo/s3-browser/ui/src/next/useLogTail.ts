import { useCallback, useEffect, useReducer, useRef, useState } from 'react';
import { fetchLogs, streamLogs, type LogEntry, type LogFilters, type LogGap } from '../adminApi';
import { useSessionExpiredOn } from '../hooks/useSessionExpiredOn';
import { useDocumentVisible } from '../useVisiblePolling';
import { EMPTY_TAIL, MAX_LINES, withBacklog, withGap, withHello, withLines, withUnsent, type TailState } from './logsView';

export type StreamState = 'off' | 'connecting' | 'open' | 'broken' | 'stopped';

type Action =
  | { type: 'reset' }
  | { type: 'backlog'; entries: LogEntry[]; truncated: boolean; lastSeq: number; bootId: string }
  | { type: 'hello'; bootId: string }
  | { type: 'lines'; entries: LogEntry[] }
  | { type: 'gap'; gap: LogGap }
  | { type: 'unsent'; why: string };

function reduce(s: TailState, a: Action): TailState {
  switch (a.type) {
    case 'reset':
      return EMPTY_TAIL;
    case 'backlog':
      return withBacklog(s, a.entries, a.truncated, a.lastSeq, a.bootId);
    case 'hello':
      return withHello(s, a.bootId);
    case 'lines':
      return withLines(s, a.entries);
    case 'gap':
      return withGap(s, a.gap);
    case 'unsent':
      return withUnsent(s, a.why);
  }
}

/**
 * The log lines of the page, held in this component only (never in a shared cache: lines can hold secrets).
 * One live stream at most, open only while Follow is on and the tab is in view. It starts after the `last_seq` of a
 * fresh backlog, so no line is lost or shown twice; lines match by `seq` inside one `boot_id`. A stream whose `hello`
 * names another process drops the lines, starts again from the new process, and the page says the proxy restarted.
 */
export function useLogTail(filters: LogFilters, follow: boolean, setFollow: (on: boolean) => void, onSessionExpired: () => void) {
  const [state, dispatch] = useReducer(reduce, EMPTY_TAIL);
  const [error, setError] = useState<unknown>(null);
  const [loading, setLoading] = useState(false);
  const [stream, setStream] = useState<StreamState>('off');
  useSessionExpiredOn(error, onSessionExpired);
  const visible = useDocumentVisible();
  const key = JSON.stringify(filters);
  const filtersRef = useRef(filters);
  filtersRef.current = filters;
  // A newer load or a filter change makes an older answer stale.
  const seq = useRef(0);
  // The process of the lines on the page; a stream `hello` with another one restarts the tail.
  const boot = useRef<string | null>(null);
  const [epoch, setEpoch] = useState(0);

  /** Loads the backlog; returns its `last_seq`, or null when it failed. */
  const load = useCallback(async (): Promise<number | null> => {
    const mine = ++seq.current;
    setLoading(true);
    try {
      const r = await fetchLogs(filtersRef.current, MAX_LINES);
      // A newer load holds the newer answer; this `last_seq` is still a safe start for a stream, since lines match by `seq`.
      if (mine === seq.current) {
        boot.current = r.boot_id;
        dispatch({ type: 'backlog', entries: r.entries, truncated: r.truncated, lastSeq: r.last_seq, bootId: r.boot_id });
        setError(null);
      }
      return r.last_seq;
    } catch (e) {
      if (mine === seq.current) setError(e);
      return null;
    } finally {
      if (mine === seq.current) setLoading(false);
    }
  }, []);

  const lastKey = useRef<string | null>(null);
  useEffect(() => {
    const changed = lastKey.current !== key;
    lastKey.current = key;
    if (changed) {
      seq.current += 1;
      boot.current = null;
      dispatch({ type: 'reset' });
    }
    if (!(follow && visible)) {
      setStream((s) => (s === 'stopped' ? s : 'off'));
      if (changed) void load();
      return;
    }
    setStream('connecting');
    let cancelled = false;
    let close: (() => void) | null = null;
    // A burst of lines renders once per frame, not once per line.
    let pending: LogEntry[] = [];
    let frame: number | null = null;
    const flush = () => {
      frame = null;
      const entries = pending;
      pending = [];
      if (entries.length > 0) dispatch({ type: 'lines', entries });
    };
    void (async () => {
      const last = await load();
      if (cancelled) return;
      if (last === null) {
        setStream('off');
        return;
      }
      close = streamLogs(filtersRef.current, last, {
        onEntry: (entry) => {
          pending.push(entry);
          frame ??= requestAnimationFrame(flush);
        },
        onHello: ({ boot_id }) => {
          if (boot.current === null || boot.current === boot_id) return;
          // The `after` of this stream is from the old process: drop it, load the new one, and connect again.
          boot.current = boot_id;
          seq.current += 1;
          dispatch({ type: 'hello', bootId: boot_id });
          setEpoch((n) => n + 1);
        },
        onGap: (gap) => {
          flush();
          dispatch({ type: 'gap', gap });
        },
        onError: (closed) => {
          if (!closed) {
            setStream('broken');
            return;
          }
          setStream('stopped');
          setFollow(false);
          // The proxy ends the stream when the session lapses: a load then meets the 401 and signs out.
          void load();
        },
        onOpen: () => setStream('open'),
        onUnsent: (why) => dispatch({ type: 'unsent', why }),
      });
    })();
    return () => {
      cancelled = true;
      close?.();
      if (frame !== null) cancelAnimationFrame(frame);
      flush();
    };
  }, [key, follow, visible, epoch, load, setFollow]);

  const turnFollow = useCallback(
    (on: boolean) => {
      if (on) setStream('off');
      setFollow(on);
    },
    [setFollow],
  );

  return { state, error, loading, stream, refresh: load, setFollow: turnFollow };
}
