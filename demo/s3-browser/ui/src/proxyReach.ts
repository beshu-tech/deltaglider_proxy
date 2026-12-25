// Whether the proxy answers: every same-origin request of the page feeds one store, and the next answer clears it. No React.

type Listener = () => void;

/** Failed requests in a row that say "down": one, so the notice shows with the first failed poll. */
const FAILS_FOR_DOWN = 1;
/** After a failed request, one probe settles it: an answer clears the notice. */
const FIRST_PROBE_MS = 1500;
/** While down, one probe each so often; the first answer clears the state. */
const PROBE_EVERY_MS = 3000;
const PROBE_TIMEOUT_MS = 2500;

let down = false;
let failures = 0;
let timer: ReturnType<typeof setTimeout> | null = null;
let rawFetch: typeof fetch | null = null;
let listening = false;
const listeners = new Set<Listener>();

export const isProxyDown = (): boolean => down;

export function subscribeProxyDown(listener: Listener): () => void {
  listeners.add(listener);
  return () => void listeners.delete(listener);
}

function setDown(next: boolean): void {
  if (down === next) return;
  down = next;
  listeners.forEach((l) => l());
}

function answered(): void {
  failures = 0;
  if (timer) clearTimeout(timer);
  timer = null;
  setDown(false);
}

function failed(): void {
  failures += 1;
  if (failures >= FAILS_FOR_DOWN) setDown(true);
  if (!timer) timer = setTimeout(() => void probe(), FIRST_PROBE_MS);
}

async function probe(): Promise<void> {
  timer = null;
  const abort = new AbortController();
  const stop = setTimeout(() => abort.abort(), PROBE_TIMEOUT_MS);
  try {
    // Any answer, a refusal too, proves that the proxy is there.
    await rawFetch!(`${location.origin}/_/health`, { cache: 'no-store', signal: abort.signal });
    answered();
  } catch {
    failures = Math.max(failures, FAILS_FOR_DOWN);
    setDown(true);
    timer = setTimeout(() => void probe(), PROBE_EVERY_MS);
  } finally {
    clearTimeout(stop);
  }
}

const isAbort = (e: unknown): boolean => e instanceof DOMException && e.name === 'AbortError';

function sameOrigin(input: RequestInfo | URL): boolean {
  try {
    const url = typeof input === 'string' ? input : input instanceof URL ? input.href : input.url;
    return new URL(url, location.href).origin === location.origin;
  } catch {
    return false;
  }
}

/** Wrap `fetch` once at start-up: an answer clears the state, a request that never reached the proxy counts as a failure. */
export function installProxyReach(): void {
  if ((window.fetch as { wrapsReach?: true }).wrapsReach) return;
  const send = window.fetch.bind(window);
  rawFetch = send;
  const wrapped: typeof fetch & { wrapsReach?: true } = async (input, init) => {
    const ours = sameOrigin(input);
    try {
      const response = await send(input, init);
      if (ours) answered();
      return response;
    } catch (e) {
      if (ours && !isAbort(e)) failed();
      throw e;
    }
  };
  wrapped.wrapsReach = true;
  window.fetch = wrapped;
  if (listening) return;
  listening = true;
  window.addEventListener('offline', () => {
    failures = FAILS_FOR_DOWN;
    setDown(true);
    if (!timer) timer = setTimeout(() => void probe(), PROBE_EVERY_MS);
  });
  window.addEventListener('online', () => {
    if (timer) clearTimeout(timer);
    timer = null;
    void probe();
  });
}
