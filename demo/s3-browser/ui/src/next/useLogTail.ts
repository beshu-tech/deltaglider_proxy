import { useCallback, useEffect, useReducer, useRef, useState } from 'react';
import { fetchLogs, streamLogs, type LogEntry, type LogFilters } from '../adminApi';
import { useSessionExpiredOn } from '../hooks/useSessionExpiredOn';
import { useDocumentVisible } from '../useVisiblePolling';
import { EMPTY_TAIL, laggedCount, MAX_LINES, withBacklog, withLine, withSkipped, type TailState } from './logsView';

export type StreamState = 'off' | 'connecting' | 'open' | 'broken' | 'stopped';

type Action = { type: 'reset' } | { type: 'backlog'; entries: LogEntry[] } | { type: 'line'; entry: LogEntry } | { type: 'skipped'; n: number };

function reduce(s: TailState, a: Action): TailState {
  switch (a.type) {
    case 'reset':
      return EMPTY_TAIL;
    case 'backlog':
      return withBacklog(s, a.entries);
    case 'line':
      return withLine(s, a.entry);
    case 'skipped':
      return withSkipped(s, a.n);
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

  const load = useCallback(async () => {
    const mine = ++seq.current;
    setLoading(true);
    try {
      const r = await fetchLogs(filtersRef.current, MAX_LINES);
      if (mine !== seq.current) return;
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
    const close = streamLogs(
      filtersRef.current,
      (entry) => dispatch({ type: 'line', entry }),
      (message) => dispatch({ type: 'skipped', n: laggedCount(message) }),
      (closed) => {
        if (!closed) {
          setStream('broken');
          return;
        }
        setStream('stopped');
        setFollow(false);
      },
      () => {
        setStream('open');
        void load();
      },
    );
    return close;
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
