import { useCallback, useEffect, useReducer, useRef, useState } from 'react';
import { fetchLogs, streamLogs, type LogEntry, type LogFilters } from '../adminApi';
import { useSessionExpiredOn } from '../hooks/useSessionExpiredOn';
import { useDocumentVisible } from '../useVisiblePolling';
import { EMPTY_TAIL, laggedCount, MAX_LINES, withBacklog, withLines, withLoadStart, withSkipped, withUnsent, type TailState } from './logsView';

export type StreamState = 'off' | 'connecting' | 'open' | 'broken' | 'stopped';

type Action =
  | { type: 'reset' }
  | { type: 'loadStart' }
  | { type: 'backlog'; entries: LogEntry[] }
  | { type: 'lines'; entries: LogEntry[] }
  | { type: 'skipped'; n: number }
  | { type: 'unsent'; why: string };

function reduce(s: TailState, a: Action): TailState {
  switch (a.type) {
    case 'reset':
      return EMPTY_TAIL;
    case 'loadStart':
      return withLoadStart(s);
    case 'backlog':
      return withBacklog(s, a.entries);
    case 'lines':
      return withLines(s, a.entries);
    case 'skipped':
      return withSkipped(s, a.n);
    case 'unsent':
      return withUnsent(s, a.why);
  }
}

/**
 * The log lines of the page, held in this component only (never in a shared cache: lines can hold secrets).
 * One live stream at most, open only while Follow is on and the tab is in view; each (re)connection loads the
 * backlog again, so a gap in the stream is filled.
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
  // Renders the stream lines that wait for their frame: they must be in the state before a backlog lands.
  const flushRef = useRef<() => void>(() => {});

  const load = useCallback(async () => {
    const mine = ++seq.current;
    dispatch({ type: 'loadStart' });
    setLoading(true);
    try {
      const r = await fetchLogs(filtersRef.current, MAX_LINES);
      if (mine !== seq.current) return;
      flushRef.current();
      dispatch({ type: 'backlog', entries: r.entries });
      setError(null);
    } catch (e) {
      if (mine === seq.current) setError(e);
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
      dispatch({ type: 'reset' });
    }
    if (!(follow && visible)) {
      setStream((s) => (s === 'stopped' ? s : 'off'));
      if (changed) void load();
      return;
    }
    setStream('connecting');
    // A burst of lines renders once per frame, not once per line.
    let pending: LogEntry[] = [];
    let frame: number | null = null;
    const flush = () => {
      frame = null;
      const entries = pending;
      pending = [];
      if (entries.length > 0) dispatch({ type: 'lines', entries });
    };
    flushRef.current = flush;
    const close = streamLogs(
      filtersRef.current,
      (entry) => {
        pending.push(entry);
        frame ??= requestAnimationFrame(flush);
      },
      (message) => dispatch({ type: 'skipped', n: laggedCount(message) }),
      (closed) => {
        if (!closed) {
          setStream('broken');
          return;
        }
        setStream('stopped');
        setFollow(false);
        // The proxy ends the stream when the session lapses: a load then meets the 401 and signs out.
        void load();
      },
      () => {
        setStream('open');
        void load();
      },
      (why) => dispatch({ type: 'unsent', why }),
    );
    return () => {
      close();
      if (frame !== null) cancelAnimationFrame(frame);
      flush();
      flushRef.current = () => {};
    };
  }, [key, follow, visible, load, setFollow]);

  const turnFollow = useCallback(
    (on: boolean) => {
      if (on) setStream('off');
      setFollow(on);
    },
    [setFollow],
  );

  return { state, error, loading, stream, refresh: load, setFollow: turnFollow };
}
