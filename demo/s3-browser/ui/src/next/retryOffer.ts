// THE rule for the Retry button of a failure toast: a refusal gets the same answer again, so it offers none.
import { isStaleVersion } from '../adminApi/rowVersion';
import { ApiError } from '../errorHandling';

/** A refusal that came back as an answer (`ok: false`, a 400 or 422 with the reason), not as a failed request. */
export class Refused extends Error {}

/** Statuses of a 4xx that a later request can clear: a timeout, too early, too many requests. */
const CLEARS_LATER = new Set([408, 425, 429]);

/** True when a repeat of the request can end differently: no answer, a gateway, a 5xx. False for a refusal. */
export function mayRetry(e: unknown): boolean {
  if (e instanceof Refused || isStaleVersion(e)) return false;
  return !(e instanceof ApiError && e.status >= 400 && e.status < 500 && !CLEARS_LATER.has(e.status));
}
