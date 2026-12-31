import { type AdminEntity, goneText } from '../adminFailure';
// Route-table fetch stub: tests mock HTTP at the network boundary, not the
// modules that call it. Unmatched requests fail the test loudly.
import { vi } from 'vitest';

export interface RecordedRequest {
  method: string;
  path: string;
  body: unknown;
  /** Request headers, names lower-cased. */
  headers: Record<string, string>;
  /** The caller's AbortSignal, if it passed one. */
  signal?: AbortSignal;
  /** The fetch cache mode of the request (`no-store`, ...), if set. */
  cache?: string;
}

type Reply = Response | (() => Response | Promise<Response>);
type Route = { method: string; path: string | RegExp; reply: (req: RecordedRequest) => Reply };

// A caller may catch the unmatched-request error, so setup.ts fails the test from this list.
const unmatched: string[] = [];

/** Returns and clears the requests that no route matched. */
export function takeUnmatchedRequests(): string[] {
  return unmatched.splice(0);
}

export function json(body: unknown, status = 200): Response {
  return new Response(JSON.stringify(body), { status, headers: { 'content-type': 'application/json' } });
}

/** The 404 of an admin item that another admin deleted, as the server sends it (`AdminError::gone`). */
export function gone(entity: AdminEntity): Response {
  return json({ error: 'not_found', message: goneText(entity), entity }, 404);
}

/** Like a real fetch: an abort rejects the pending request with the signal's reason. */
function abortable(response: Response | Promise<Response>, signal: AbortSignal | undefined): Promise<Response> {
  if (!signal) return Promise.resolve(response);
  if (signal.aborted) return Promise.reject(signal.reason);
  return new Promise((resolve, reject) => {
    signal.addEventListener('abort', () => reject(signal.reason), { once: true });
    Promise.resolve(response).then(resolve, reject);
  });
}

export function mockFetch() {
  // Every IAM page reads the kept-aside changes: none, unless a test routes them.
  const routes: Route[] = [{ method: 'GET', path: '/_/api/admin/iam/held', reply: () => json({ rows: [] }) }];
  const calls: RecordedRequest[] = [];
  const spy = vi.fn(async (input: RequestInfo | URL, init: RequestInit = {}) => {
    const url = typeof input === 'string' ? input : input instanceof URL ? input.href : input.url;
    const path = url.replace(/^https?:\/\/[^/]+/, '');
    // The AWS SDK's browser build passes a Request and no init.
    const request = typeof input === 'object' && 'method' in input ? input : undefined;
    const method = (init.method ?? request?.method ?? 'GET').toUpperCase();
    let body: unknown = init.body;
    if (typeof body === 'string') {
      try {
        body = JSON.parse(body);
      } catch {
        /* raw text body */
      }
    }
    const headers: Record<string, string> = {};
    new Headers(init.headers ?? request?.headers).forEach((v, k) => {
      headers[k] = v;
    });
    const req: RecordedRequest = { method, path, body, headers, signal: init.signal ?? request?.signal ?? undefined, cache: init.cache ?? request?.cache };
    calls.push(req);
    // Newest route first, so a test can override a default.
    for (let i = routes.length - 1; i >= 0; i--) {
      const r = routes[i];
      const hit = typeof r.path === 'string' ? r.path === path.split('?')[0] : r.path.test(path);
      if (r.method === method && hit) {
        const reply = r.reply(req);
        const made = typeof reply === 'function' ? reply() : reply.clone();
        // A real response knows the URL it answers: the proxy's admin errors name their entity by it.
        const named = (res: Response) => Object.defineProperty(res, 'url', { value: url.startsWith('http') ? url : `http://localhost${url}` });
        return abortable(made instanceof Promise ? made.then(named) : named(made), req.signal);
      }
    }
    unmatched.push(`${method} ${path}`);
    throw new Error(`unmocked fetch: ${method} ${path}`);
  });
  vi.stubGlobal('fetch', spy);
  return {
    calls,
    on(method: string, path: string | RegExp, reply: Reply | ((req: RecordedRequest) => Reply)) {
      routes.push({
        method: method.toUpperCase(),
        path,
        reply: (req) => (typeof reply === 'function' && reply.length > 0 ? (reply as (r: RecordedRequest) => Reply)(req) : (reply as Reply)),
      });
      return this;
    },
    callsTo(method: string, path: string) {
      return calls.filter((c) => c.method === method.toUpperCase() && c.path.split('?')[0] === path);
    },
  };
}

/** A section GET as the server sends it: JSON plus its ETag. */
export function versioned(body: unknown, etag = '"v1"', status = 200): Response {
  return new Response(JSON.stringify(body), { status, headers: { 'content-type': 'application/json', etag } });
}

/** Empty sign-in lists (mapping rules, providers, identities) that a delete dialog reads; a later route overrides one. */
export function mockSignInLists(http: ReturnType<typeof mockFetch>) {
  for (const list of ['mappings', 'providers', 'identities']) http.on('GET', `/_/api/admin/ext-auth/${list}`, json([]));
}
