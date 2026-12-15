// ─────────────────────────────────────────────────────────────
// Operational logs (Diagnostics → Logs panel) — backlog + live tail.
// Server-side types: src/logs.rs::LogEntry. Keep in sync.
// ─────────────────────────────────────────────────────────────
import { adminJson, BASE } from './core';

export interface LogEntry {
  seq: number; // position in the ring: orders and dedupes lines
  ts: string; // ISO-8601 UTC
  level: string; // ERROR | WARN | INFO | DEBUG | TRACE
  target: string; // module path
  message: string;
  fields: Record<string, unknown>;
}

export interface LogsResponse {
  /** Newest first. */
  entries: LogEntry[];
  limit: number;
  /** More lines matched than `limit`: older matching lines exist in the proxy. */
  truncated: boolean;
  /** The newest `seq` of the ring: pass it as `after` to the stream. */
  last_seq: number;
  /** The proxy process: `seq` restarts at 1 when it changes. */
  boot_id: string;
}

/** The first event of a stream: which process answers and its newest `seq`. */
interface LogHello {
  boot_id: string;
  last_seq: number;
}

/** The lines `from_seq ..= to_seq` were not sent: the ring evicted them, or they fell beyond the replay bound. */
export interface LogGap {
  from_seq: number;
  to_seq: number;
}

export interface LogStreamHandlers {
  onEntry: (entry: LogEntry) => void;
  onHello?: (hello: LogHello) => void;
  onGap?: (gap: LogGap) => void;
  /** `closed`: the browser gave up (the server answered with an error status). */
  onError?: (closed: boolean) => void;
  onOpen?: () => void;
  onUnsent?: (why: string) => void;
}

export interface LogFilters {
  level?: string;
  target?: string;
  q?: string;
}

function filterParams(f: LogFilters): URLSearchParams {
  const p = new URLSearchParams();
  if (f.level) p.set('level', f.level);
  if (f.target) p.set('target', f.target);
  if (f.q) p.set('q', f.q);
  return p;
}

/** Recent backlog (newest first), server-side filtered. */
export async function fetchLogs(filters: LogFilters = {}, limit = 200): Promise<LogsResponse> {
  const p = filterParams(filters);
  p.set('limit', String(limit));
  return adminJson(`/api/admin/logs?${p}`, { context: 'Logs fetch' });
}

/**
 * Live tail via SSE. `after` is the `last_seq` of the backlog: the stream then
 * sends every later line once, and a `hello` event names the process, and a `gap` event names lines not sent.
 * Returns an unsubscribe function that closes the stream. Uses the native
 * EventSource (no dep); cookies ride along because it's same-origin.
 */
export function streamLogs(filters: LogFilters, after: number | undefined, h: LogStreamHandlers): () => void {
  const p = filterParams(filters);
  if (after !== undefined) p.set('after', String(after));
  const es = new EventSource(`${BASE}/api/admin/logs/stream?${p}`, { withCredentials: true });

  es.addEventListener('log', (ev) => {
    try {
      h.onEntry(JSON.parse((ev as MessageEvent).data) as LogEntry);
    } catch {
      h.onUnsent?.('malformed frame');
    }
  });
  es.addEventListener('hello', (ev) => {
    try {
      h.onHello?.(JSON.parse((ev as MessageEvent).data) as LogHello);
    } catch {
      // No hello, no restart check: the lines still arrive.
    }
  });
  es.addEventListener('gap', (ev) => {
    try {
      h.onGap?.(JSON.parse((ev as MessageEvent).data) as LogGap);
    } catch {
      h.onUnsent?.('malformed gap frame');
    }
  });
  es.onopen = () => h.onOpen?.();
  es.onerror = (ev) => {
    // The server's named `error` event (a line it could not serialise) also lands here; the stream stays open.
    if (ev instanceof MessageEvent) {
      h.onUnsent?.(String(ev.data));
      return;
    }
    // EventSource auto-reconnects; `closed`: the browser gave up.
    h.onError?.(es.readyState === EventSource.CLOSED);
  };

  return () => es.close();
}
