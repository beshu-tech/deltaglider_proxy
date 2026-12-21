import { ApiError } from './errorHandling';
import { registerIdentityCache } from './identityCaches';
import { queryClient } from './queries/client';
import { qk } from './queries/keys';

/** How long after a failure the health check is asked again every few seconds (the server confirms a failed request with a probe). */
const TROUBLE_WINDOW_MS = 30_000;
let troubleAt = 0;
registerIdentityCache(() => {
  troubleAt = 0;
});

/** A request showed that a backend fails: ask the server for its health at once, and go on asking quickly until it has settled. */
export function noteBackendTrouble(): void {
  troubleAt = Date.now();
  void queryClient.invalidateQueries({ queryKey: qk.backends.list(), exact: true });
}

/** True from a failed request until the window ends. */
export function inBackendTrouble(now = Date.now()): boolean {
  return now - troubleAt < TROUBLE_WINDOW_MS;
}

/** Pure: a failed request that shows a backend that fails: no answer at all, or a 5xx. A 4xx answer is the proxy's own (a sign-in, a permission). */
export function showsBackendTrouble(err: unknown): boolean {
  const status = err instanceof ApiError ? err.status : (err as { $metadata?: { httpStatusCode?: number } })?.$metadata?.httpStatusCode;
  return status === undefined || status === 0 || status >= 500;
}
