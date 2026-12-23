// === Whoami / Login-as ===
import { ApiError, parseErrorBody } from '../errorHandling';
import { noteAccount } from '../accountStatus';
import { plainError } from '../plainError';
import { deniedReasonOf } from '../adminDenial';
import { adminFetch, loginFailureFromResponse, safeJson, signInRequest } from './core';
import type { IamPermission } from './users';

export interface ExternalProviderInfo {
  name: string;
  type: string;
  display_name: string;
}

export interface WhoamiResponse {
  /** `deny_all`: no IAM user, no bootstrap pair and no `authentication:
   *  none` — S3 refuses every request; only the admin password signs in. */
  mode: 'bootstrap' | 'iam' | 'open' | 'deny_all';
  /** Running proxy version — only present when the request carried a live session. */
  version?: string;
  /** UTC build timestamp of the running binary — same gate as `version`. */
  build_time?: string;
  user: { name: string; access_key_id: string; is_admin: boolean; /** False for a disabled account with a live session. */ enabled?: boolean; permissions?: IamPermission[] } | null;
  /** How the session signed in; absent without a session (or on servers before 1.19). */
  auth_method?: 'bootstrap' | 'iam' | 'iam_browser' | 'open' | 'external';
  config_db_mismatch?: boolean;
  /** Typed lock signal from the server: 'locked' when the config DB is
   *  bootstrap-hash-mismatched. Prefer this over inferring from error text. */
  lock_state?: 'locked';
  external_providers?: ExternalProviderInfo[];
}

/** Single source of truth for "is the config DB locked": typed signal first,
 *  the older bool kept only as a fallback for servers predating lock_state. */
export function isConfigDbLocked(info: WhoamiResponse): boolean {
  return info.lock_state === 'locked' || info.config_db_mismatch === true;
}

/**
 * True for a request the caller cancelled (its AbortSignal fired). That is
 * not a failure: nothing is logged, the caller has moved on.
 */
function isAbort(err: unknown, signal?: AbortSignal): boolean {
  return signal?.aborted === true || (err instanceof DOMException && err.name === 'AbortError');
}

/**
 * The identity of this browser session. `signal` cancels it (a view that
 * goes away before the answer comes): a cancelled request logs nothing.
 */
export async function whoami(signal?: AbortSignal): Promise<WhoamiResponse> {
  try {
    const res = await adminFetch('/api/whoami', 'GET', undefined, undefined, undefined, signal);
    if (!res.ok) return { mode: 'bootstrap', user: null };
    const info = await safeJson<WhoamiResponse>(res);
    noteAccount(info);
    return info;
  } catch (err) {
    if (!isAbort(err, signal)) console.warn('whoami request failed:', err);
    return { mode: 'bootstrap', user: null };
  }
}

/**
 * Is there a live session? One public request that always answers 200: only a live
 * session gets the `version`. `null` = no answer (a network blip): the caller then asks the
 * session endpoints. This keeps the sign-in page from logging two 401s for a probe it expects.
 */
export async function hasLiveSession(): Promise<boolean | null> {
  try {
    const res = await adminFetch('/api/whoami', 'GET');
    if (!res.ok) return null;
    const info = await safeJson<WhoamiResponse>(res);
    return info.version !== undefined;
  } catch {
    return null;
  }
}

export async function resolveIamIdentity(
  accessKeyId: string,
  secretAccessKey: string,
  signal?: AbortSignal,
): Promise<WhoamiResponse | null> {
  try {
    const res = await adminFetch('/api/iam/identity', 'POST', {
      access_key_id: accessKeyId,
      secret_access_key: secretAccessKey,
    }, undefined, undefined, signal);
    if (!res.ok) return null;
    return await safeJson(res);
  } catch (err) {
    if (!isAbort(err, signal)) console.warn('IAM identity resolve failed:', err);
    return null;
  }
}

const NOT_ADMIN_TEXT = 'Admin access denied: the credentials are not valid or the user has no admin permission';

export type LoginAsResult = { ok: true } | { ok: false; status: number; error: string; /** The account is an admin from other addresses only. */ otherAddress?: boolean };

/**
 * IAM admin sign-in with S3 keys. On failure, `status` tells the caller WHY:
 * 403 is the server's single answer for "unknown key, wrong secret, or not an
 * admin"; 429 (rate limit) and 5xx are not an answer about the user at all.
 */
export async function loginAs(accessKeyId: string, secretAccessKey: string): Promise<LoginAsResult> {
  // A user who is not an admin is known before the request: login-as would only answer 403, and the browser logs that.
  const known = await resolveIamIdentity(accessKeyId, secretAccessKey);
  if (known?.user && !known.user.is_admin) return { ok: false, status: 403, error: NOT_ADMIN_TEXT, otherAddress: deniedReasonOf(known.user.permissions) === 'other-address' };
  try {
    const locked = await signInRequest('/api/admin/login-as', {
      access_key_id: accessKeyId,
      secret_access_key: secretAccessKey,
    }, 'Admin sign-in');
    return locked ?? { ok: true };
  } catch (e) {
    if (!(e instanceof ApiError)) throw e; // network failure: the caller shows it
    if (e.status === 403) return { ok: false, status: 403, error: NOT_ADMIN_TEXT };
    return { ok: false, status: e.status, error: plainError(e, 'The admin sign-in failed.').text };
  }
}

/** THE rule for "fall back to a files-only session": login-as said 403. A rate
 *  limit or a server error must be shown, never silently downgraded. */
export function isNotAdminDenial(result: LoginAsResult): boolean {
  return !result.ok && result.status === 403;
}

/** IAM non-admin: cookie + server-stored S3 creds (survives hard refresh). */
export async function browserSessionConnect(req: {
  access_key_id: string;
  secret_access_key: string;
  endpoint: string;
  region?: string;
  bucket?: string;
}): Promise<{ ok: boolean; error?: string }> {
  const res = await adminFetch('/api/admin/session/browser-connect', 'POST', {
    access_key_id: req.access_key_id,
    secret_access_key: req.secret_access_key,
    endpoint: req.endpoint,
    region: req.region,
    bucket: req.bucket ?? '',
  });
  if (res.ok) return { ok: true };
  if (res.status === 429) return { ok: false, error: await loginFailureFromResponse(res) };
  let error = 'Could not create browser session';
  try {
    error = parseErrorBody(await res.json()).message ?? error;
  } catch {
    /* keep generic */
  }
  return { ok: false, error };
}

/** Open auth mode only: cookie + anonymous S3 creds for hard refresh. */
export async function openBrowserConnect(req: {
  endpoint: string;
  region?: string;
  bucket?: string;
}): Promise<{ ok: boolean; error?: string }> {
  const res = await adminFetch('/api/admin/session/open-browser-connect', 'POST', {
    endpoint: req.endpoint,
    region: req.region,
    bucket: req.bucket ?? '',
  });
  if (res.ok) return { ok: true };
  if (res.status === 429) return { ok: false, error: await loginFailureFromResponse(res) };
  let error = 'Could not start open browser session';
  try {
    error = parseErrorBody(await res.json()).message ?? error;
  } catch {
    /* keep generic */
  }
  return { ok: false, error };
}
