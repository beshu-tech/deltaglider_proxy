// ─────────────────────────────────────────────────────────────
// Operational logs (Diagnostics → Logs panel) — backlog + live tail.
// Server-side types: src/logs.rs::LogEntry. Keep in sync.
// ─────────────────────────────────────────────────────────────
import { adminJson, BASE } from './core';

export interface LogEntry {
  ts: string; // ISO-8601 UTC
  level: string; // ERROR | WARN | INFO | DEBUG | TRACE
  target: string; // module path
  message: string;
  fields: Record<string, unknown>;
}

interface LogsResponse {
  entries: LogEntry[];
  limit: number;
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
 * Live tail via SSE. Calls `onEntry` per new log line (matching the same
 * server-side filter), `onError` on stream failure. Returns an unsubscribe
 * function that closes the stream. Uses the native EventSource (no dep);
 * cookies ride along because it's same-origin.
 */
export function streamLogs(
  filters: LogFilters,
  onEntry: (entry: LogEntry) => void,
  onLagged?: (msg: string) => void,
  onError?: (closed: boolean) => void,
  onOpen?: () => void,
  onUnsent?: (why: string) => void,
): () => void {
  const p = filterParams(filters);
  const es = new EventSource(`${BASE}/api/admin/logs/stream?${p}`, { withCredentials: true });

  es.addEventListener('log', (ev) => {
    try {
      onEntry(JSON.parse((ev as MessageEvent).data) as LogEntry);
    } catch {
      onUnsent?.('malformed frame');
    }
  });
  es.addEventListener('lagged', (ev) => {
    onLagged?.((ev as MessageEvent).data as string);
  });
  es.onopen = () => onOpen?.();
  es.onerror = (ev) => {
    // The server's named `error` event (a line it could not serialise) also lands here; the stream stays open.
    if (ev instanceof MessageEvent) {
      onUnsent?.(String(ev.data));
      return;
    }
    // EventSource auto-reconnects; `closed`: the browser gave up (the server answered with an error status).
    onError?.(es.readyState === EventSource.CLOSED);
  };

  return () => es.close();
}
