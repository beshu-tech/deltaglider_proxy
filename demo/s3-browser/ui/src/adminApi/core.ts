// Admin API client core: shared fetch glue + cross-cutting types.
import type { DerivedLimits } from '../derivedLimits';
import { ApiError, isSessionExpired, parseErrorBody, throwApiError } from '../errorHandling';
import { loginFailureMessage, passwordChangeLockoutMessage, retryAfterSeconds } from '../loginError';
import type { EnvOverride } from '../envOverrides';
import { withPlainDowngrades, type EncryptionDowngrade } from '../encryptionDowngrade';
import { encodeToken, type StorageRefusal } from '../storageChange';
import type { OpenAccessChange } from '../openAccess';

export type { EncryptionDowngrade };
import { BASE as APP_BASE } from '../urlState';
import { isAccountLost } from '../adminFailure';
import { noteAccountLost, requestRelogin } from '../sessionRelogin';
import { confirmLoop, withStorageConfirm } from '../confirmBroker';
import { announceAdminSignIn } from '../sessionSignal';

/** API path prefix: the SPA base without its trailing slash (`/_`). One
 *  source — `urlState.BASE` — so the app routes and the API cannot drift. */
export const BASE = APP_BASE.replace(/\/+$/, '');

/** A request body sent verbatim (not JSON-encoded), with its content type. */
interface RawBody {
  raw: BodyInit;
  contentType: string;
}

/**
 * Endpoints that answer the session question themselves (sign-in, sign-out,
 * the session probe and credential restore, the unauthenticated whoami) or
 * that use 401 for a wrong secret the user typed (recover-db). A 401 from
 * them is their answer, never a reason to prompt.
 */
const NO_RELOGIN = /\/api\/(whoami|admin\/(login|login-as|logout|session|recover-db|oauth)(\/|\?|$))/;

/** A 401: no live session, so a new sign-in cures it. A 403 of a session that is not an administrator is not cured by one (the page says so). */
function responseIsExpiredSession(res: Response): boolean {
  return res.status === 401;
}

/** A 403 that says the account is no longer an administrator: the app leaves the admin pages and says why, in both interfaces. */
async function tellIfAccountLost(res: Response): Promise<void> {
  const body = (await res.clone().json().catch(() => null)) as { error?: unknown } | null;
  const code = typeof body?.error === 'string' ? body.error : undefined;
  if (isAccountLost({ status: res.status, code })) noteAccountLost();
}

const OTHER_USER =
  'This step did not run: it belongs to the user who signed in before you. Check the page, then do the step again if you want it.';

/**
 * THE place where an admin request meets an expired session. It asks the
 * mounted ReloginModal to sign in again (sessionRelogin.ts) and sends the
 * same request once more (a change only for the same user); without a modal, or when the admin cancels, the
 * original response goes back to the caller. Every admin request goes
 * through here (adminFetch, and the ZIP download); a source test keeps raw
 * `fetch` out of the rest of src.
 */
export async function fetchWithRelogin(url: string, init: RequestInit): Promise<Response> {
  const res = await fetch(url, init);
  if (NO_RELOGIN.test(url)) return res;
  if (res.status === 403) await tellIfAccountLost(res);
  if (!responseIsExpiredSession(res)) return res;
  const background = (init.method ?? 'GET').toUpperCase() === 'GET';
  const answer = await requestRelogin({ background });
  if (!answer) return res;
  // A read is safe for any user; a change of the first user is not the second one's.
  if (answer === 'other-user' && !background) throw new ApiError(OTHER_USER, 409, 'other_user');
  return fetch(url, init);
}

/**
 * Shared fetch wrapper — handles credentials, JSON serialization, content-type.
 * A `rawBody` is sent as-is instead of a JSON `body` (e.g. a backup zip).
 */
export async function adminFetch(
  path: string,
  method = 'GET',
  body?: unknown,
  rawBody?: RawBody,
  extraHeaders?: Record<string, string>,
  signal?: AbortSignal,
): Promise<Response> {
  const opts: RequestInit = { method, credentials: 'include', signal };
  const headers: Record<string, string> = { ...extraHeaders };
  if (rawBody) {
    headers['Content-Type'] = rawBody.contentType;
    opts.body = rawBody.raw;
  } else if (body !== undefined) {
    headers['Content-Type'] = 'application/json';
    opts.body = JSON.stringify(body);
  }
  if (Object.keys(headers).length > 0) opts.headers = headers;
  return fetchWithRelogin(`${BASE}${path}`, opts);
}

interface AdminRequestOptions {
  method?: string;
  /** JSON-encoded request body. */
  body?: unknown;
  /** Operator-facing prefix of the error message ("Delete user 4 failed (409): …").
   *  Defaults to `API <path>`, the shape `safeJson` always produced. */
  context?: string;
  /** Aborts the request (the promise rejects with the signal's reason). */
  signal?: AbortSignal;
  /** Extra request headers, for example `Accept` for a streamed answer. */
  headers?: Record<string, string>;
}

function defaultContext(path: string): string {
  return `API ${BASE}${path.split('?')[0]}`;
}

/**
 * THE admin request helper: sends the request and throws an `ApiError`
 * (status + server detail, via `throwApiError`) on any non-2xx response.
 * Returns the raw `Response` for non-JSON bodies (text, blob, 204).
 */
export async function adminRequest(
  path: string,
  { method = 'GET', body, context, signal, headers }: AdminRequestOptions = {},
): Promise<Response> {
  const res = await adminFetch(path, method, body, undefined, headers, signal);
  if (!res.ok) await throwApiError(res, context ?? defaultContext(path));
  return res;
}

/** The server is busy: send the same request again after `retryAfterSecs`. */
export interface Busy {
  busy: true;
  retryAfterSecs: number;
}

/** `adminRequest` for an endpoint that answers 429 + `Retry-After` when it is busy: the wait comes back, other failures throw. */
export async function adminRequestUnlessBusy(path: string, { method = 'GET', body, context, signal, headers }: AdminRequestOptions = {}): Promise<Response | Busy> {
  const res = await adminFetch(path, method, body, undefined, headers, signal);
  if (res.status === 429) return { busy: true, retryAfterSecs: retryAfterSeconds(res.headers.get('retry-after')) ?? 1 };
  if (!res.ok) await throwApiError(res, context ?? defaultContext(path));
  return res;
}

/** `adminRequest` + parse the JSON body. Use this for every JSON endpoint. */
export async function adminJson<T>(path: string, opts: AdminRequestOptions = {}): Promise<T> {
  return safeJson<T>(await adminRequest(path, opts));
}

export { plainError, backendHealthSentence, type PlainError } from '../plainError';

/** Password sign-in. On failure, `error` is the full sentence to show
 *  (see `loginFailureMessage`: a 429 reads as a lockout with the wait). */
export async function adminLogin(password: string): Promise<{ ok: boolean; error?: string }> {
  const res = await adminFetch('/api/admin/login', 'POST', { password });
  if (res.ok) {
    announceAdminSignIn();
    return { ok: true };
  }
  return { ok: false, error: await loginFailureFromResponse(res) };
}

/**
 * A sign-in POST. A lockout (429) comes back as a result with the lockout
 * sentence (the wait is in `Retry-After`, which an ApiError does not
 * carry); any other failure throws the usual ApiError. Null = signed in.
 */
export async function signInRequest(
  path: string,
  body: unknown,
  context: string,
): Promise<{ ok: false; status: 429; error: string } | null> {
  const res = await adminFetch(path, 'POST', body);
  if (res.status === 429) return { ok: false, status: 429, error: await loginFailureFromResponse(res) };
  if (!res.ok) await throwApiError(res, context);
  announceAdminSignIn();
  return null;
}

/** The sign-in failure sentence for a non-2xx sign-in response. */
export async function loginFailureFromResponse(res: Response): Promise<string> {
  const data = (await res.json().catch(() => ({}))) as { retry_after_secs?: unknown };
  return loginFailureMessage({
    status: res.status,
    error: parseErrorBody(data).message,
    retryAfterSecs: retryAfterSeconds(res.headers.get('retry-after'), data),
  });
}

export async function adminLogout(): Promise<void> {
  // Best-effort: the response status is deliberately ignored. Logout must
  // never throw — the caller clears local credentials/session regardless, and
  // a failed server-side logout shouldn't trap the user in a logged-in UI.
  await adminFetch('/api/admin/logout', 'POST').catch(() => undefined);
}

export interface AdminConfig {
  listen_addr: string;
  /** Restart-only settings that are saved but not live: the running process has the old value. */
  restart_pending?: string[];
  // Compression
  max_delta_ratio: number;
  /** The effective `max_object_size` in bytes (for `auto`, the derived one). */
  max_object_size: number;
  /** The effective upload limits and where each comes from; null before the
   *  proxy measured its spool disk at start. */
  limits?: DerivedLimits | null;
  cache_size_mb: number;
  metadata_cache_mb: number;
  codec_concurrency: number;
  codec_timeout_secs: number;
  // Limits
  request_timeout_secs: number;
  max_concurrent_requests: number;
  max_multipart_uploads: number;
  // Auth
  auth_enabled: boolean;
  access_key_id: string | null;
  // Security
  clock_skew_seconds: number;
  replay_window_secs: number;
  rate_limit_max_attempts: number;
  rate_limit_window_secs: number;
  rate_limit_lockout_secs: number;
  session_ttl_hours: number;
  trust_proxy_headers: boolean;
  secure_cookies: boolean;
  debug_headers: boolean;
  // Sync
  config_sync_bucket: string | null;
  /** The built-in delta-eligible file types (extensions without the dot). */
  delta_extensions_default?: string[];
  // Per-bucket policies
  bucket_policies: Record<
    string,
    {
      /** Omit / inherit; explicit override; JSON `null` on merge clears override (RFC 7396). */
      compression?: boolean | null;
      max_delta_ratio?: number;
      /** File types tried as deltas on top of the built-in list, and
       *  built-in types stored whole (`delta_extensions_default`). */
      delta_extensions?: { add?: string[]; remove?: string[] };
      backend?: string;
      alias?: string;
      /**
       * Key prefixes with anonymous read access. The canonical
       * "entire bucket is public" representation is a single empty
       * string `[""]` — the PublicPrefixSnapshot treats the empty
       * prefix as matching every key. Round-trips to/from `public: true`
       * via the backend's `BucketPolicyConfig::normalize` /
       * `collapse_to_shorthand`.
       */
      public_prefixes?: string[];
      /**
       * Shorthand form (Phase 3b.1): `public: true` expands to
       * `public_prefixes: [""]` server-side. The admin API accepts
       * either form on PATCH; responses always carry the expanded
       * form so the UI doesn't need to handle both at display time.
       */
      public?: boolean;
      quota_bytes?: number;
      /** Declared replication destination: client writes 403; replication
       *  is the single writer (safe on non-CAS backends like B2). */
      replication_target_only?: boolean;
    }
  >;
  // Multi-backend
  backends: BackendInfo[];
  default_backend: string | null;
  // Logging
  log_level: string;
  // Operator-authored admission blocks (Phase 3b.2). The new
  // Admission tab in the admin UI reads/writes this. Round-tripped
  // verbatim — no client-side transformation.
  admission_blocks: AdmissionBlock[];
  // IAM source-of-truth mode (Phase 3c.1). `"gui"` (DB authoritative)
  // or `"declarative"` (YAML authoritative; IAM mutation routes 403).
  iam_mode: IamMode;
  /** Fields a `DGP_*` environment variable controls (secrets carry no value). */
  env_overrides?: EnvOverride[];
  /** Whether the config file can be written (an apply persists to it). */
  config_file_writable?: boolean;
  /** The OAuth callback URL that `advanced.public_url` pins; null when unset. */
  oauth_callback_url?: string | null;
  /** `advanced.public_url`, the endpoint clients use; null when unset. */
  public_url?: string | null;
}

export type IamMode = 'gui' | 'declarative';

/**
 * Operator-authored admission block. Structure mirrors the backend
 * `AdmissionBlockSpec` — round-tripped verbatim through PATCH /config.
 *
 * Validation (duplicate names, bad Reject status, source_ip_list cap,
 * path_glob syntax, reserved `public-prefix:*` name prefix) runs
 * server-side at PATCH time; clients should display any resulting
 * `warnings` strings to the operator.
 */
export interface AdmissionBlock {
  name: string;
  match: AdmissionMatch;
  action: AdmissionAction;
}

interface AdmissionMatch {
  method?: string[];
  source_ip_list?: string[];
  bucket?: string;
  path_glob?: string;
  authenticated?: boolean;
}

type AdmissionAction =
  | 'allow-anonymous'
  | 'deny'
  | 'continue'
  | { type: 'reject'; status: number; message?: string };

/**
 * Per-backend encryption status. Non-secret-only — the raw key never
 * leaves the server. Step 7 reads this to render the encryption
 * subsection in BackendsPanel and the per-bucket badge in BucketsPanel.
 *
 * `mode` values match the YAML wire tag:
 *   - `"none"` — plaintext.
 *   - `"aes256-gcm-proxy"` — proxy-side AES-256-GCM. `has_key` true
 *     iff the key material is actually loaded; `key_id` is the stable
 *     identifier stamped on every written object.
 *   - `"sse-kms"` — AWS KMS. `kms_key_id` is the ARN / alias.
 *   - `"sse-s3"` — AWS-managed AES256.
 *
 * `shim_active` is true when a `legacy_key` is configured — the
 * decrypt-only shim during a proxy→native mode transition. UI
 * surfaces this as an info banner reminding the operator to clear
 * `legacy_key` once all historical objects are gone.
 */
export type BackendEncryptionMode =
  | 'none'
  | 'aes256-gcm-proxy'
  | 'sse-kms'
  | 'sse-s3';

export interface BackendEncryptionSummary {
  mode: BackendEncryptionMode;
  has_key: boolean;
  key_id?: string;
  kms_key_id?: string;
  shim_active: boolean;
  /** Id of the decrypt-only legacy key: the id that a removal confirms. */
  legacy_key_id?: string;
  opaque_etag?: boolean;
}

/** A bucket whose conversion an apply would start (validate). */
export interface ConversionPreview {
  bucket: string;
  /** Objects counted, at most 10,000. */
  objects: number;
  /** The bucket holds more than `objects`. */
  more: boolean;
  /** The backend keeps old versions of the bucket. */
  versioned: boolean;
}

/** A conversion that an apply started, with its re-encrypt job. */
interface ConversionStarted {
  bucket: string;
  /** The run id of the conversion marker (hex). */
  run: string;
  /** The marker was there before the apply. */
  reused: boolean;
  /** The re-encrypt job on this node. */
  job_id: number;
  versioned: boolean;
  /** The queued job deletes the noncurrent plaintext versions. */
  purge_plaintext_versions: boolean;
}

/** A conversion whose window an apply opened, with no re-encrypt job. */
export interface ConversionWithoutJob {
  bucket: string;
  run: string;
  reused: boolean;
  versioned: boolean;
  /** Why no job was queued, for the advice. */
  kind: 'pending' | 'active_job' | 'not_atomic' | 'failed' | 'not_encrypting';
  /** The server's reason. */
  reason: string;
}

export interface BackendInfo {
  name: string;
  backend_type: string;
  path: string | null;
  endpoint: string | null;
  region: string | null;
  force_path_style: boolean | null;
  has_credentials: boolean;
  /** S3 access key id (an identifier; the secret is never returned). */
  access_key_id?: string;
  /** Per-backend encryption status. */
  encryption: BackendEncryptionSummary;
  /**
   * Conditional-write verdict from the startup backend-capability gate
   * (guard B). Absent when the gate didn't assess this backend
   * (single-instance, or no client-writable routed buckets on it).
   */
  capability?: BackendCapabilityVerdict;
  /**
   * Connectivity/auth health from the boot probe + 30s re-probe loop.
   * Absent when probing is disabled (DGP_BOOT_BACKEND_PROBE=off).
   */
  health?: BackendHealthEntry;
  /** The modes that a bucket's own encryption block accepts on this
   *  backend (GET /backends only). */
  bucket_encryption_modes?: BackendEncryptionMode[];
  /** Buckets on this backend that are read-only: they encrypt with the
   *  proxy, and the backend does not support atomic writes (verdict
   *  `non-cas`; omitted when empty; GET /backends only). */
  read_only_buckets?: string[];
  /** The server's plain words for `capability` (GET /backends only). */
  capability_words?: string | null;
  /** The server's sentence why proxy AES is not offered on this backend
   *  (no proven atomic writes), ending with the doc link. */
  proxy_unavailable?: string | null;
  /** The backend stores buckets that encrypt with the proxy and has no
   *  verdict yet: writes to them get 503 until the check ends. */
  atomic_writes_checking?: boolean;
}

/** Mirror of the server's coordination::CapabilityVerdict (kebab-case tag). */
export type BackendCapabilityVerdict =
  | {
      verdict: 'cas-verified';
      via: 'probe' | 'local-filesystem';
      /** The ETag form the backend enforces in If-Match (unquoted on Ceph RGW, e.g. Hetzner). */
      if_match?: 'quoted' | 'unquoted';
    }
  | { verdict: 'non-cas' }
  | { verdict: 'unknown'; reason: string };

/** Mirror of the server's coordination::health::HealthEntry (kebab-case tag). */
export type BackendHealthEntry = {
  /** Unix seconds of the probe that established this verdict. */
  probed_at: number;
} & (
  | { status: 'healthy' }
  | { status: 'auth-rejected'; detail: string }
  | { status: 'unreachable'; detail: string }
  | { status: 'erroring'; detail: string }
);

/** Throws `ApiError` on failure. Callers detect expiry with
 *  `useSessionExpiredOn(error, …)`; a failed load is NOT a config (never
 *  read a missing `iam_mode` as GUI mode). */
/**
 * Remove the bootstrap SigV4 pair (`access.access_key_id` +
 * `access.secret_access_key`). An empty field in a section PUT means
 * "keep" (the GET redacts the secret), so removal is its own request.
 *
 * Wire contract (`remove_bootstrap_credentials` in src/api/admin/config/mod.rs):
 *   DELETE /_/api/admin/config/bootstrap-credentials
 *     200 {"removed": bool, "warnings": [...]}  removed (or nothing to remove);
 *         a warning names an IAM user that still holds the same key
 *     409 {"error": ...}  refused: no IAM users yet, or env variables set the pair
 */
/** A refusal that a tick lifts (more access without a key) throws `ConfirmableRefusal`: run it in `withStorageConfirm`. */
export async function removeBootstrapCredentials(confirm?: ConfirmHeaders): Promise<{ removed: boolean; warnings: string[] }> {
  const res = await adminJson<{ removed?: boolean; warnings?: string[] }>(
    '/api/admin/config/bootstrap-credentials',
    { method: 'DELETE', context: 'Remove bootstrap credentials', headers: confirmHeaderMap(confirm) },
  );
  return { removed: res.removed ?? false, warnings: res.warnings ?? [] };
}

export async function getAdminConfig(): Promise<AdminConfig> {
  return adminJson('/api/admin/config', { context: 'Config load' });
}

/**
 * Ask the server whether the session cookie is still valid. Answers
 * `valid: false` only when the server says so, or when the request itself
 * reports an expired session (401 / `admin_session_required`). Any other
 * failure (5xx, a gateway blip, no network) is NOT an answer: it throws an
 * `ApiError`, so a poller keeps its last-known state instead of ejecting the
 * operator and losing unsaved edits.
 */
export async function checkSession(): Promise<{ valid: boolean; admin_gui: boolean }> {
  let data: { valid?: boolean; admin_gui?: boolean };
  try {
    data = await adminJson('/api/admin/session', { context: 'Session check' });
  } catch (e) {
    if (isSessionExpired(e)) return { valid: false, admin_gui: false };
    if (e instanceof ApiError) throw e;
    throw new ApiError(`Session check failed: ${e instanceof Error && e.message ? e.message : 'network error'}`, 0);
  }
  return { valid: data.valid === true, admin_gui: data.admin_gui === true };
}

/** Safely parse JSON from response, falling back to text for non-JSON content types. */
export async function safeJson<T>(res: Response): Promise<T> {
  if (!res.ok) {
    const path = (() => {
      try {
        return new URL(res.url).pathname;
      } catch {
        return 'request';
      }
    })();
    await throwApiError(res, `API ${path}`);
  }
  const ct = res.headers.get('content-type') || '';
  if (ct.includes('application/json')) {
    return res.json();
  }
  const text = await res.text();
  try {
    return JSON.parse(text);
  } catch {
    throw new Error(text || `Unexpected response (${res.status})`);
  }
}

/**
 * Dry-run a synthetic request through the live admission chain
 * (`POST /api/admin/config/trace`). Throws ApiError on a non-2xx, so
 * callers detect an expired session with `isSessionExpired`.
 */
export async function traceAdmission<T>(body: unknown): Promise<T> {
  return adminJson<T>('/api/admin/config/trace', { method: 'POST', body, context: 'Trace' });
}

/**
 * Fetch the current runtime config as canonical YAML (four-section
 * shape, secrets redacted). Backs the "Copy as YAML" / "Export"
 * button flows. Returns the raw YAML string — the UI renders it
 * syntax-highlighted in a modal.
 */
/**
 * The version of the whole config document (the ETag of the export). Read it
 * BEFORE the dry run of a YAML and send it with the apply of the same text.
 */
export async function getConfigDocumentVersion(): Promise<string | null> {
  const res = await adminRequest('/api/admin/config/export', { context: 'Config version' });
  return res.headers.get('etag');
}

export async function exportConfigYaml(): Promise<string> {
  const res = await adminRequest('/api/admin/config/export', { context: 'Config export' });
  return res.text();
}

interface ConfigValidateResponse extends StorageRefusal {
  ok: boolean;
  warnings: string[];
  error?: string;
  /** Set on a refusal that only a confirmation lifts (see `EncryptionDowngrade`). */
  encryption_downgrades?: EncryptionDowngrade[];
  /** More access for requests with no key that the write did not confirm. */
  open_access?: OpenAccessChange;
}

/**
 * Dry-run a YAML document against the live server's validator. No
 * runtime state is mutated. The "Import YAML" flow uses this before
 * showing a confirm-apply dialog.
 */
export async function validateConfigYaml(yaml: string, confirm?: ConfirmHeaders): Promise<ConfigValidateResponse> {
  const path = '/api/admin/config/validate';
  const headers = confirmHeaderMap(confirm);
  const res = await adminFetch(path, 'POST', { yaml }, undefined, Object.keys(headers).length > 0 ? headers : undefined);
  const refused = await refusalBody<ConfigValidateResponse>(res, (b) => b.ok === false);
  if (refused) return refused;
  if (!res.ok) await throwApiError(res, defaultContext(path));
  return safeJson<ConfigValidateResponse>(res);
}

/**
 * THE rule for a refused config write: the server answers a refusal with a
 * non-2xx status (400, 422, ...) AND the write's own result body
 * (`ok: false` or `applied: false`, with the error, the warnings and the
 * diff). That body is the answer the caller shows, not an exception. Null
 * when `res` is a success or another failure (a session error has no
 * result body, so it still throws).
 */
export async function refusalBody<T>(res: Response, isRefusal: (body: T) => boolean): Promise<T | null> {
  if (res.ok) return null;
  if (!(res.headers.get('content-type') || '').includes('application/json')) return null;
  const data = (await res.clone().json().catch(() => null)) as T | null;
  return data !== null && typeof data === 'object' && isRefusal(data) ? withPlainDowngrades(data) : null;
}

/** A change refused because the backend has no atomic writes (HTTP 409,
 *  N2): encryption needs them. The `error` text says it in plain words. */
export interface AtomicWritesRefusal {
  code: 'atomic_writes_required';
  backend: string;
  probe: 'non-cas' | 'unknown';
  /** The probe result in plain words. */
  probe_result: string;
  doc_url: string;
}

/** A JSON POST whose non-2xx answer is a result, not an error, when
 *  `isRefusal` holds for its body (a 409 that names what it refused);
 *  any other failure throws the usual ApiError. */
export async function adminPostOrRefusal<T>(
  path: string,
  body: unknown,
  isRefusal: (body: T) => boolean,
  context: string,
): Promise<T> {
  const res = await adminFetch(path, 'POST', body);
  const refused = await refusalBody<T>(res, isRefusal);
  if (refused) return refused;
  if (!res.ok) await throwApiError(res, context);
  return safeJson<T>(res);
}

export interface ConfigApplyResponse extends StorageRefusal {
  /** Set on a refusal for lack of atomic writes. */
  atomic_writes?: AtomicWritesRefusal;
  applied: boolean;
  persisted: boolean;
  requires_restart: boolean;
  warnings: string[];
  error?: string;
  /** Set when the apply worked in memory but the file write failed. */
  persist_error?: string;
  /** Set on a refusal that only a confirmation lifts (see `EncryptionDowngrade`). */
  encryption_downgrades?: EncryptionDowngrade[];
  /** More access for requests with no key that the write did not confirm. */
  open_access?: OpenAccessChange;
}

/**
 * Apply a full YAML config document. The server runs validation,
 * merges runtime secrets forward, atomically swaps the in-memory
 * config, and persists to disk. Admin GUI's "Import from YAML" and
 * "Paste YAML" flows both terminate here.
 */
export async function applyConfigYaml(yaml: string, version?: string | null, confirm?: ConfirmHeaders): Promise<ConfigApplyResponse> {
  const path = '/api/admin/config/apply';
  const headers = { ...confirmHeaderMap(confirm), ...(version ? { 'If-Match': version } : {}) };
  const res = await adminFetch(path, 'POST', { yaml }, undefined, Object.keys(headers).length > 0 ? headers : undefined);
  // The document changed after the version was read: the caller checks again (no write happened).
  if (res.status === 409 && version) {
    const body = (await res.clone().json().catch(() => null)) as { error?: string; current_version?: string } | null;
    if (body?.error?.startsWith('config_conflict')) throw new ConfigConflictError(body.error, body.current_version ?? null);
  }
  // 500 with `applied: true` + `persist_error`: live, but not saved to the
  // file. An outcome to report, not a failed apply (same as putSection).
  if (res.status === 500) {
    const data = (await res.clone().json().catch(() => null)) as ConfigApplyResponse | null;
    if (data?.applied && data.persist_error) return data;
  }
  const refused = await refusalBody<ConfigApplyResponse>(res, (b) => b.applied === false);
  if (refused) return refused;
  if (!res.ok) await throwApiError(res, defaultContext(path));
  return safeJson<ConfigApplyResponse>(res);
}

/** The setup wizard's answers: the only settings a setup write can change. */
export interface SetupAnswers {
  access_key_id?: string;
  secret_access_key?: string;
  backend?:
    | { type: 'filesystem'; path: string }
    | { type: 's3'; endpoint?: string; region: string; force_path_style: boolean; access_key_id?: string; secret_access_key?: string };
  public_bucket?: string;
}

/** One change of a setup, as the server names it (never a value). */
export type SetupChange =
  | { setting: 'access_key_id' }
  | { setting: 'secret_access_key' }
  | { setting: 'authentication' }
  | { setting: 'backend'; backend: string; fields: string[] }
  | { setting: 'public_bucket'; bucket: string }
  | { setting: 'other'; path: string };

/** A setup write's answer: the apply outcome and what it changes. */
export interface SetupResponse extends ConfigApplyResponse {
  changes: SetupChange[];
  /** False while IAM users exist: S3 clients then sign with IAM keys, not the bootstrap pair. */
  bootstrap_keys_sign: boolean;
}

async function setupRequest(path: string, answers: SetupAnswers, confirm?: ConfirmHeaders): Promise<SetupResponse> {
  const headers = confirmHeaderMap(confirm);
  const res = await adminFetch(path, 'POST', answers, undefined, Object.keys(headers).length > 0 ? headers : undefined);
  if (res.status === 500) {
    const data = (await res.clone().json().catch(() => null)) as SetupResponse | null;
    if (data?.applied && data.persist_error) return data;
  }
  const refused = await refusalBody<SetupResponse>(res, (b) => b.applied === false && typeof b.error === 'string');
  if (refused) return refused;
  if (!res.ok) await throwApiError(res, defaultContext(path));
  const body = await safeJson<SetupResponse>(res);
  // A dry run that waits only for a tick answers 200: its refusal gets the same plain words.
  return body.applied === false && typeof body.error === 'string' ? withPlainDowngrades(body) : body;
}

/** Apply the wizard's answers over the running configuration; every other setting stays. */
export function applySetup(answers: SetupAnswers, confirm?: ConfirmHeaders): Promise<SetupResponse> {
  return setupRequest('/api/admin/config/setup', answers, confirm);
}

/** What `applySetup` would change, with no change. */
export function validateSetup(answers: SetupAnswers, confirm?: ConfirmHeaders): Promise<SetupResponse> {
  return setupRequest('/api/admin/config/setup/validate', answers, confirm);
}

// ═══════════════════════════════════════════════════════════════════
// Full-IAM YAML export / import.
//
// Distinct from the runtime-config YAML above: this round-trips the
// ENTIRE IAM state (users, groups, OAuth providers, group-mapping
// rules) as an `access:`-shaped declarative YAML. Export includes
// REAL secrets (secret_access_key, client_secret) so the round-trip
// is lossless — the file holds live credentials, so the UI warns
// prominently. Import is validate (dry-run diff) → confirm → apply.
// ═══════════════════════════════════════════════════════════════════

/**
 * Export the full IAM state as declarative YAML. With
 * `includeSecrets` (the default for this flow), the document carries
 * real `secret_access_key` / `client_secret` values so a re-import
 * is lossless. ⚠️ The returned text contains LIVE credentials.
 */
export async function exportFullIamYaml(includeSecrets = true): Promise<string> {
  const qs = includeSecrets ? '?include_secrets=true' : '';
  const res = await adminRequest(`/api/admin/config/declarative-iam-export${qs}`, {
    context: 'Full IAM export',
  });
  return res.text();
}

/** Per-category change counts returned by the IAM import dry-run and apply. */
export interface IamImportSummary {
  users_created: number;
  users_updated: number;
  users_deleted: number;
  groups_created: number;
  groups_updated: number;
  groups_deleted: number;
  providers_created: number;
  providers_updated: number;
  providers_deleted: number;
  mapping_rules_replaced: number;
  /** OAuth login bindings that the import adds or changes (an unchanged
   *  binding does not count). */
  external_identities_applied: number;
  no_changes: boolean;
  /** Of the dry run: the version of the IAM set that it read. Send it with the apply. */
  version?: string;
}

/** A dry run of a full-IAM import, with what the user confirmed in it: the apply sends the same confirmations. */
export type IamImportPlan = IamImportSummary & { confirm?: ConfirmHeaders };

/**
 * Dry-run a full-IAM YAML import: parse + diff against the live DB,
 * returning the change summary WITHOUT mutating any state. Powers the
 * confirm-before-apply preview.
 */
export async function validateFullIamYaml(yaml: string, confirm?: ConfirmHeaders): Promise<IamImportPlan> {
  // An import that gives keyless requests access asks here; the apply sends the same confirmations.
  const { answer, confirm: said } = await confirmLoop((c) => adminJson<IamImportSummary>('/api/admin/config/declarative-iam-validate', {
    method: 'POST',
    body: { yaml },
    context: 'Full IAM import validation',
    headers: confirmHeaderMap(c),
  }), confirm);
  return said ? { ...answer, confirm: said } : answer;
}

/**
 * Apply a full-IAM YAML import: reconcile the entire IAM set
 * atomically (single SQLite transaction), rebuild the index, sync to
 * peers, and audit each mutation. Returns the applied change summary.
 */
export async function applyFullIamYaml(yaml: string, version?: string | null, confirm?: ConfirmHeaders): Promise<IamImportSummary> {
  return withStorageConfirm((c) => adminJson('/api/admin/config/declarative-iam-apply', {
    method: 'POST',
    body: { yaml },
    context: 'Full IAM import apply',
    headers: { ...confirmHeaderMap(c), ...(version ? { 'If-Match': `"${version}"` } : {}) },
  }), confirm);
}

// ═══════════════════════════════════════════════════════════════════
// Section-level config API (Wave 1 of the admin UI revamp).
// ═══════════════════════════════════════════════════════════════════

/** Four top-level sections of the YAML config, matching the sidebar groups. */
export type SectionName = 'admission' | 'access' | 'storage' | 'advanced';

/**
 * Response from section PUT / validate. Mirrors `SectionApplyResponse`
 * on the backend. The `diff` field drives the plan-diff-apply dialog
 * (§5.3 of the admin UI revamp plan).
 */
export interface SectionApplyResponse extends StorageRefusal {
  ok: boolean;
  /** Set on a refusal for lack of atomic writes (409). */
  atomic_writes?: AtomicWritesRefusal;
  /** Set on a refusal that only a confirmation lifts (see `EncryptionDowngrade`). */
  encryption_downgrades?: EncryptionDowngrade[];
  /** More access for requests with no key that the write did not confirm. */
  open_access?: OpenAccessChange;
  /** Warnings this change introduces. */
  warnings?: string[];
  /** Warnings the current config already produces, unchanged by this apply. */
  existing_warnings?: string[];
  requires_restart?: boolean;
  /** One line per changed restart-required field (what `requires_restart` is about). */
  restart_reasons?: string[];
  /** The config file holds the change. */
  persisted?: boolean;
  /** Set when the PUT applied in memory but the config file write failed
   *  (HTTP 500, `ok: true`): the change is lost at the next restart. */
  persist_error?: string;
  error?: string;
  /**
   * `{ section: { "field.path": { before, after } } }`. Only present
   * when validation succeeded far enough to compute a diff — malformed
   * bodies return `ok: false` without a diff.
   */
  diff?: Record<string, Record<string, { before: unknown; after: unknown }>>;
  /** Validate: the buckets whose conversion the apply would start. */
  conversion_preview?: ConversionPreview[];
  /** Apply: the conversions the apply started, with their jobs. */
  conversions?: ConversionStarted[];
  /** Apply: the conversions whose window opened with no job. */
  conversions_without_job?: ConversionWithoutJob[];
}

/**
 * Fetch one top-level section of the runtime config. Returns the
 * parsed JSON body — the shape is the section's type
 * (`AdmissionSection` / `AccessSection` / `StorageSection` /
 * `AdvancedSection` on the backend). Secrets are redacted.
 *
 * Empty-default sections return `{}`; the UI treats absent keys as
 * defaults and lets `FormField`'s placeholder carry the default
 * value.
 */
export async function getSection<T = unknown>(section: SectionName): Promise<T> {
  return adminJson(`/api/admin/config/section/${section}`, {
    context: `Section fetch (${section})`,
  });
}

/**
 * Fetch one section as canonical YAML text (the `?format=yaml`
 * variant). Backs the per-section Copy-as-YAML button.
 */
export async function getSectionYaml(section: SectionName): Promise<string> {
  const res = await adminRequest(`/api/admin/config/section/${section}?format=yaml`, {
    context: `Section YAML fetch (${section})`,
  });
  return res.text();
}

/** A read whose answer had no version: no write can be checked against it, so none is built. */
export class SectionVersionMissingError extends Error {
  constructor(section: SectionName) {
    super(`The proxy sent no version of the ${section} settings, so nothing is written. Reload the page and try again.`);
    this.name = 'SectionVersionMissingError';
  }
}

let makeRead!: <T>(section: SectionName, body: T, version: string | null) => SectionRead<T>;
let versionOf!: (read: SectionRead<unknown>) => string | null;

/**
 * One section read and its version (the `ETag`). Only `getSectionVersioned`
 * makes one, and a section write takes one: the write sends the version of
 * the read that its body was built against, never a version from elsewhere.
 */
export class SectionRead<T = unknown> {
  readonly #version: string | null;
  private constructor(
    readonly section: SectionName,
    readonly body: T,
    version: string | null,
  ) {
    this.#version = version;
  }
  static {
    makeRead = (section, body, version) => new SectionRead(section, body, version);
    versionOf = (read) => read.#version;
  }
  /** Both reads have a version, and it is the same one. */
  sameVersion(other: SectionRead<unknown>): boolean {
    return this.#version !== null && this.#version === versionOf(other);
  }
}

/** The `If-Match` of a write built against `read`; a read with no version refuses. */
function ifMatchOf(section: SectionName, read: SectionRead<unknown>): string {
  const version = versionOf(read);
  if (read.section !== section || version === null) throw new SectionVersionMissingError(section);
  return version;
}

/** A section GET plus its version, for a later section write (optimistic concurrency). */
export async function getSectionVersioned<T = unknown>(section: SectionName): Promise<SectionRead<T>> {
  const res = await adminRequest(`/api/admin/config/section/${section}`, {
    context: `Section fetch (${section})`,
  });
  return makeRead(section, await safeJson<T>(res), res.headers.get('etag'));
}

/**
 * A section PUT refused because the section changed after this editor
 * loaded it (another tab or admin). `currentVersion` is the server's
 * version now.
 */
export class ConfigConflictError extends Error {
  readonly currentVersion: string | null;
  constructor(message: string, currentVersion: string | null) {
    super(message);
    this.name = 'ConfigConflictError';
    this.currentVersion = currentVersion;
  }
}

/**
 * Apply a section body. On success: the section slice is swapped
 * in-memory, side effects (engine rebuild, log reload, IAM state,
 * snapshot rebuilds) fire, and the on-disk config file is
 * rewritten. Response carries a diff for the Apply dialog.
 */
export async function putSection<T = unknown>(
  section: SectionName,
  body: T,
  /** The read that `body` was built against: its version goes out as `If-Match`. */
  read: SectionRead<unknown>,
  /** Confirmation headers (see `ConfirmHeaders`). */
  confirm?: ConfirmHeaders
): Promise<SectionApplyResponse & { version?: string | null }> {
  const path = `/api/admin/config/section/${section}`;
  const headers = { ...confirmHeaderMap(confirm), 'If-Match': ifMatchOf(section, read) };
  const res = await adminFetch(path, 'PUT', body, undefined, headers);
  // A 409 for lack of atomic writes is a refusal of the change, not a
  // stale version: the caller shows its `error`.
  const atomic = await refusalBody<SectionApplyResponse>(res, (b) => b.ok === false && !!b.atomic_writes);
  if (atomic) return atomic;
  if (res.status === 409) {
    const data = (await res.json().catch(() => ({}))) as { error?: string };
    throw new ConfigConflictError(
      data.error ?? `The ${section} section changed after you loaded it.`,
      res.headers.get('etag'),
    );
  }
  // 500 with `ok: true` + `persist_error`: applied in memory, not saved to
  // the file. That is an outcome to report, not a failed apply.
  if (res.status === 500) {
    const data = (await res.clone().json().catch(() => null)) as SectionApplyResponse | null;
    if (data?.ok && data.persist_error) return { ...data, version: res.headers.get('etag') };
  }
  const refused = await refusalBody<SectionApplyResponse>(res, (b) => b.ok === false);
  if (refused) return refused;
  if (!res.ok) await throwApiError(res, defaultContext(path));
  const resp = await safeJson<SectionApplyResponse>(res);
  return { ...resp, version: res.headers.get('etag') };
}

/**
 * Dry-run a section body. No runtime mutation, no persist. Returns
 * `{ ok, warnings, requires_restart, diff }` for the plan step of
 * the plan-diff-apply dialog.
 */
export async function validateSection<T = unknown>(
  section: SectionName,
  body: T,
  /** The read that `body` was built against: a write that landed after it gives a 409 here. */
  read: SectionRead<unknown>,
  confirm?: ConfirmHeaders
): Promise<SectionApplyResponse> {
  const path = `/api/admin/config/section/${section}/validate`;
  const headers = { ...confirmHeaderMap(confirm), 'If-Match': ifMatchOf(section, read) };
  const res = await adminFetch(path, 'POST', body, undefined, headers);
  if (res.status === 409) {
    const atomic = await refusalBody<SectionApplyResponse>(res, (b) => b.ok === false && !!b.atomic_writes);
    if (atomic) return atomic;
    const data = (await res.json().catch(() => ({}))) as { error?: string };
    throw new ConfigConflictError(data.error ?? `The ${section} section changed after you loaded it.`, res.headers.get('etag'));
  }
  // A refusal (400/422 with `ok: false`) goes to the ApplyDialog, which
  // shows its error, warnings and diff.
  const refused = await refusalBody<SectionApplyResponse>(res, (b) => b.ok === false);
  if (refused) return refused;
  if (!res.ok) await throwApiError(res, defaultContext(path));
  return safeJson<SectionApplyResponse>(res);
}

/**
 * Confirmations that a config change carries as request headers, because
 * the server refuses the change without them (issue #116):
 *   * `keyRemovals`: key ids whose removal the operator confirmed after a
 *     legacy-key scan found no object under them
 *     (`X-DGP-Confirm-Key-Removal`).
 *   * `downgrades`: buckets whose new writes the operator confirmed to
 *     store as plaintext (`X-DGP-Confirm-Encryption-Downgrade: <bucket>`).
 *   * `backendDowngrades`: backends whose own encryption the operator
 *     confirmed to turn off; the token `backend:<name>` covers the buckets
 *     that inherit from the backend. Without the confirmation the server
 *     answers 422 (a migrate start 400), naming the token.
 * The validate request carries the same headers, so a validate answers
 * what the apply would.
 */
export interface ConfirmHeaders {
  keyRemovals?: string[];
  downgrades?: string[];
  backendDowngrades?: string[];
  /** A change of `default_backend` that makes the buckets without a route
   *  store plaintext (token `route:default`). */
  routeDefault?: boolean;
  /** `all@<digest>` of a refusal's storage rows: confirms every row of it (`X-DGP-Confirm-Storage-Change`). */
  storageAll?: string;
  /** Storage row tokens that the surface confirms itself (a pin to the bucket's own holder). */
  storageTokens?: string[];
  /** Not a confirmation but an option of the same write: the re-encrypt
   *  jobs that the write queues for versioned buckets delete the
   *  noncurrent plaintext versions (`X-DGP-Purge-Plaintext-Versions`). */
  purgePlaintextVersions?: boolean;
  /** The token of a change that gives requests with no key more access (`X-DGP-Confirm-Open-Access`). */
  openAccess?: string;
}

const CONFIRM_OPEN_ACCESS_HEADER = 'X-DGP-Confirm-Open-Access';
const CONFIRM_KEY_REMOVAL_HEADER = 'X-DGP-Confirm-Key-Removal';
const CONFIRM_DOWNGRADE_HEADER = 'X-DGP-Confirm-Encryption-Downgrade';
const PURGE_PLAINTEXT_VERSIONS_HEADER = 'X-DGP-Purge-Plaintext-Versions';
const CONFIRM_STORAGE_HEADER = 'X-DGP-Confirm-Storage-Change';

/** Pure: the request headers of `confirm` (empty lists send nothing). */
export function confirmHeaderMap(confirm?: ConfirmHeaders): Record<string, string> {
  const out: Record<string, string> = {};
  // The server splits on ',' first, then decodes: every value goes encoded.
  if (confirm?.keyRemovals && confirm.keyRemovals.length > 0) {
    out[CONFIRM_KEY_REMOVAL_HEADER] = confirm.keyRemovals.map(encodeToken).join(',');
  }
  const downgrades = [
    ...(confirm?.downgrades ?? []),
    ...(confirm?.backendDowngrades ?? []).map((b) => `backend:${b}`),
    ...(confirm?.routeDefault ? ['route:default'] : []),
  ];
  if (downgrades.length > 0) out[CONFIRM_DOWNGRADE_HEADER] = downgrades.map(encodeToken).join(',');
  // `all@` covers every row, the surface's own token too: the header holds one or the other.
  if (confirm?.storageAll) out[CONFIRM_STORAGE_HEADER] = confirm.storageAll;
  else if (confirm?.storageTokens && confirm.storageTokens.length > 0) out[CONFIRM_STORAGE_HEADER] = confirm.storageTokens.map(encodeToken).join(',');
  if (confirm?.purgePlaintextVersions) out[PURGE_PLAINTEXT_VERSIONS_HEADER] = 'true';
  if (confirm?.openAccess) out[CONFIRM_OPEN_ACCESS_HEADER] = confirm.openAccess;
  return out;
}

interface PasswordChangeResponse {
  ok: boolean;
  error?: string;
  /** A lockout (429) says `too_many_attempts` in `error`, the wait in `retry_after_secs`. */
  retry_after_secs?: number;
}

interface TestS3Request {
  endpoint?: string;
  region?: string;
  force_path_style?: boolean;
  access_key_id?: string;
  secret_access_key?: string;
}

export interface TestS3Response {
  success: boolean;
  buckets?: string[];
  error?: string;
  error_kind?: string;
}

export async function testS3Connection(req: TestS3Request): Promise<TestS3Response> {
  return adminJson('/api/admin/test-s3', { method: 'POST', body: req });
}

export async function changeAdminPassword(
  currentPassword: string,
  newPassword: string
): Promise<PasswordChangeResponse> {
  // The server refuses with 400/403/409/500 and `{ok: false, error}`: the
  // caller shows that error, so it is a result, not an exception.
  const path = '/api/admin/password';
  const res = await adminFetch(path, 'PUT', { current_password: currentPassword, new_password: newPassword });
  const refused = await refusalBody<PasswordChangeResponse>(res, (b) => b.ok === false);
  if (refused) {
    // A lockout is the shared limiter's answer: its `error` is a code, so
    // the page gets the sentence with the wait (header, else the body).
    if (res.status === 429 || refused.error === 'too_many_attempts') {
      const secs = retryAfterSeconds(res.headers.get('retry-after'), refused);
      return { ok: false, error: passwordChangeLockoutMessage(secs) };
    }
    return refused;
  }
  if (!res.ok) await throwApiError(res, defaultContext(path));
  return safeJson<PasswordChangeResponse>(res);
}
