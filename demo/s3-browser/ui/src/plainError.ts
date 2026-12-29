/**
 * THE error-to-words layer (UX harvest C2, D17, D24).
 *
 * Every failure the UI shows passes through `plainError`: an `ApiError` of
 * an admin or an S3 request, a raw AWS SDK error, a fetch `TypeError`, an
 * `Error`, or the operator-facing string that `describeS3Error` builds
 * ("Upload object x failed (403) [AccessDenied]: … (request-id: …)").
 *
 * The result is ONE plain sentence a person can act on (`text`), and the raw
 * wire text (`details`) for a "Details" disclosure: the status code, the
 * error code, `[internal]`, the request id and the server text live ONLY in
 * `details`. Render it with <ErrorState> or <PlainErrorAlert>, never as
 * `err.message` (source test `noRawErrorText.test.ts`).
 *
 * Pure: no React, no fetch, so the whole truth table is unit-tested
 * (`plainError.test.ts`).
 */
import { isAccountDisabled } from './accountStatus';
import { ADMIN_FAILURE, type AdminEntity, adminFailureKind, goneEntityOf, goneText } from './adminFailure';
import { ApiError, NO_S3_KEYS_CODE, NO_S3_KEYS_TEXT } from './errorHandling';
import { queryClient } from './queries/client';
import { qk } from './queries/keys';
import { sizeWords } from './storageStatusView';

/** An error as the UI shows it: one plain sentence, and the raw text for a
 *  "Details" disclosure when the sentence leaves something out. */
export interface PlainError {
  text: string;
  details?: string;
}

/** Pure: the plain sentence for the cause of a failed backend probe
 *  (`HealthVerdict::cause`: "<kind> (<detail>) — <advice>"). */
function probeCauseSentence(kind: string, detail: string): string {
  // A filesystem root that is not served (`storage/filesystem/root.rs`: "the data directory '<path>' <why>").
  const root = /^the data directory '(.+?)' (is missing|is not a directory|is empty and has no \.dg-root file|lost its \.dg-root file|holds its \.dg-root file, but its set-up failed: (.*))/.exec(detail);
  if (root) {
    const [, path, why, failure] = root;
    if (why === 'is missing') return `The directory ${path} does not exist.`;
    if (why === 'is not a directory') return `${path} is not a directory.`;
    if (why.startsWith('lost')) return `The directory ${path} lost its .dg-root file. A volume may be unmounted: mount it again.`;
    if (why.startsWith('holds')) return `The directory ${path} has its .dg-root file, but the proxy cannot set it up: ${failure.replace(/\s*\(os error \d+\)/, '').replace(/\.$/, '')}.`;
    return `The directory ${path} has no .dg-root file. To use it as a new data directory, create an empty file with that name in it. If a volume belongs there, mount it.`;
  }
  // A filesystem probe reports "<path>: <io error> (os error N)".
  const io = /^(\/.*?): (.+?)(?: \(os error \d+\))?$/.exec(detail);
  if (io) {
    const [, path, cause] = io;
    if (/permission denied/i.test(cause)) return `The proxy cannot write to ${path} (permission denied).`;
    if (/read-only file system/i.test(cause)) return `The proxy cannot write to ${path}: the file system is read-only.`;
    if (/not a directory/i.test(cause)) return `${path} is not a directory, or a part of the path is a file.`;
    if (/no space left/i.test(cause)) return `The disk of ${path} is full.`;
    return `The proxy cannot use ${path}: ${cause.charAt(0).toLowerCase()}${cause.slice(1)}.`;
  }
  if (kind === 'credentials rejected') return 'The backend refuses the access key or the secret key.';
  if (kind === 'backend erroring') return 'The backend answers, but with server errors.';
  if (/dns|lookup address|name or service not known|no such host/i.test(detail)) {
    return 'The proxy cannot find the endpoint host name (DNS).';
  }
  if (/connection refused/i.test(detail)) return 'The endpoint refuses the connection.';
  if (/timed? ?out/i.test(detail)) return 'The endpoint does not answer in time.';
  if (/certificate|tls|ssl/i.test(detail)) return 'The TLS connection to the endpoint fails (certificate).';
  return 'The proxy cannot reach the endpoint.';
}

/** Pure: the plain sentence for a backend health verdict that is not
 *  healthy (`BackendHealthEntry`: the badge title and "Test connection"). */
export function backendHealthSentence(status: 'auth-rejected' | 'unreachable' | 'erroring', detail: string): string {
  const kind = status === 'auth-rejected' ? 'credentials rejected' : status === 'erroring' ? 'backend erroring' : 'endpoint unreachable';
  return probeCauseSentence(kind, detail);
}

/** Pure: the plain sentence for a server health cause ("<kind> (<detail>) — <advice>", `HealthVerdict::cause`) or a storage error text; never the raw text. */
export function healthCauseSentence(cause: string): string {
  const m = /^(credentials rejected|endpoint unreachable|backend erroring|data directory not served) \(([\s\S]*)\) — /.exec(cause);
  if (m) return probeCauseSentence(m[1], m[2]);
  // Any other text is a storage error: its words classify it, and it never shows as it is.
  return knownErrorSentence(cause) ?? probeCauseSentence('endpoint unreachable', cause);
}

/** The sentence of a rule expression that does not compile; a dialog shows it at the field. */
export const NOT_A_REGEX = 'This is not a valid regular expression.';

/** Pure: one plain sentence for a server error text, or null when the
 *  text has no known shape (the caller then shows it as it is). */
function knownErrorSentence(text: string): string | null {
  const probe = /failed its connection probe — (credentials rejected|endpoint unreachable|backend erroring|data directory not served) \((.*)\) — /.exec(text);
  if (probe) {
    const unchanged = /nothing was changed/i.test(text) ? ' Nothing was changed.' : '';
    return `${probeCauseSentence(probe[1], probe[2])}${unchanged}`;
  }
  // The storage layer's text of a backend that did not answer ("Backend unavailable (timed out or unreachable): <where>: <cause>").
  const down = /^Backend unavailable \(timed out or unreachable\): ([\s\S]*)$/.exec(text);
  if (down) return probeCauseSentence('endpoint unreachable', down[1]);
  // A bucket name the server refuses ("bucket: invalid bucket name: A bucket name has 3 to 63 characters"): its reason is the sentence.
  const badName = /^(?:bucket: )?invalid bucket name: ([\s\S]+)$/i.exec(text);
  if (badName) return asSentence(badName[1]);
  // A mapping rule whose email_regex does not compile (`validate_mapping_rule`): the pattern and the field name stay out of the sentence.
  if (/^invalid email_regex pattern:/i.test(text)) return NOT_A_REGEX;
  const own = /^replication rule '([^']+)': the destination \S+ contains the source (\S+) \(both are the storage [^)]*\)/.exec(text);
  if (own) return `The destination of rule ${own[1]} contains its own source (${own[2]}). Use a destination prefix outside the source, or another bucket.`;
  const rule = /^replication rule '([^']+)': ([\s\S]+)$/.exec(text);
  if (rule) return `Rule ${rule[1]} is not valid: ${rule[2].replace(/\.$/, '')}.`;
  return null;
}

/** Pure: a sentence starts with a capital and ends with a full stop. */
function asSentence(text: string): string {
  const t = text.replace(/\s*\(os error \d+\)/g, '').trim();
  if (!t) return t;
  // An identifier ("cache_size_mb", "storage.buckets") keeps its case.
  const word = t.split(/\s/, 1)[0];
  const first = /^[a-z][a-z']*[,:]?$/.test(word) ? t.charAt(0).toUpperCase() + t.slice(1) : t;
  return /[.!?]$/.test(first) ? first : `${first}.`;
}


/** The facts of a failed request, from any error shape. */
interface ErrorFacts {
  /** HTTP status; 0 = no HTTP answer (network), undefined = not known. */
  status?: number;
  code?: string;
  /** The server's own text (JSON `message`, S3 `<Message>`). */
  detail?: string;
  /** The proxy's machine reason (`x-deltaglider-reason`), e.g. `uploads-paused`. */
  reason?: string;
  /** The full operator-facing text, for `details`. */
  raw: string;
  /** The missing item that the admin 404 names. */
  entity?: AdminEntity;
}

type SdkLikeError = {
  name?: string;
  message?: string;
  Code?: string;
  code?: string;
  $metadata?: { httpStatusCode?: number; requestId?: string };
  $response?: { headers?: Record<string, string> };
};

/** "<context> failed (<status>) [<code>]: <text> (request-id: <id>)" — the
 *  operator-facing shape of `throwApiError` and `describeS3Error`. */
const WIRE_SHAPE = /^.*? failed(?: \((\d{3})\))?(?: \[([\w.:-]+)\])?: (.*?)(?: \(request-id: [^)]*\))?$/s;

/** Pure: the facts of any error value. */
function errorFacts(err: unknown): ErrorFacts {
  if (err instanceof ApiError) {
    const wire = WIRE_SHAPE.exec(err.message);
    return { status: err.status, code: err.code, detail: err.detail ?? wire?.[3], reason: err.reason, raw: err.message, entity: err.entity };
  }
  const sdk = (err && typeof err === 'object' ? err : {}) as SdkLikeError;
  if (sdk.$metadata) {
    const code = sdk.Code || sdk.code || sdk.name;
    const id = sdk.$metadata.requestId;
    const status = sdk.$metadata.httpStatusCode;
    const raw = `${status ? `(${status}) ` : ''}${code ? `[${code}] ` : ''}${sdk.message ?? ''}${id ? ` (request-id: ${id})` : ''}`.trim();
    return { status, code, detail: sdk.message, reason: sdk.$response?.headers?.['x-deltaglider-reason'], raw };
  }
  const text = err instanceof Error ? err.message : typeof err === 'string' ? err : '';
  if (err instanceof TypeError && /failed to fetch|networkerror|load failed|network request failed/i.test(text)) {
    return { status: 0, raw: text };
  }
  const bare = /^HTTP (\d{3})$/.exec(text.trim());
  if (bare) return { status: Number(bare[1]), raw: text };
  const wire = WIRE_SHAPE.exec(text);
  if (wire && (wire[1] || wire[2])) {
    return { status: wire[1] ? Number(wire[1]) : undefined, code: wire[2], detail: wire[3], raw: text };
  }
  return { raw: text };
}

/** Pure: a generic SDK/statusHint text that says nothing the sentence does not. */
const GENERIC_DETAIL =
  /^(UnknownError|Unknown|Server internal error\.?|internal|Access denied.*|Bad request.*|Requested resource was not found\.?|Rate limited.*|Payload too large.*|Gateway .*|Service unavailable.*|Please reduce your request rate\.?|HTTP \d+)$/i;

/** The text of every scrubbed admin 5xx (`INTERNAL_MESSAGE` in src/api/admin/error.rs). */
const SCRUBBED_DETAIL = /^internal server error; the server log has the details$/i;

/** The sentence of an HTTP status that says it all, whatever the body. */
const STATUS_SENTENCE: Record<number, string> = {
  401: ADMIN_FAILURE.ended.text,
  413: 'The request is larger than the proxy accepts.',
  429: 'Too many requests. Wait a moment and try again.',
};

/** Pure: a server text that names a deltaglider.com doc page. The proxy's
 *  enforcement messages (a read-only encrypted bucket, a backend whose
 *  atomic writes are not verified yet) end with their how-to link: that
 *  sentence is specific, so the UI shows it instead of a generic one. */
const NAMES_A_DOC = /https:\/\/(?:www\.)?deltaglider\.com\/docs\//;

/** S3 codes that mean "these credentials do not sign in". */
const SIGN_IN_CODES = new Set(['InvalidAccessKeyId', 'SignatureDoesNotMatch']);

/** Pure: only a new sign-in cures this failure: the keys are wrong or stale. (An admin 401 is the relogin's.) */
export function needsSignIn(err: unknown): boolean {
  if (err == null) return false;
  const { code } = errorFacts(err);
  return code !== undefined && SIGN_IN_CODES.has(code);
}

/** Pure: the plain sentence for an S3 (or HTTP) failure, or null. */
function knownRequestSentence({ status, code, detail, reason, entity }: ErrorFacts): string | null {
  if (reason === 'uploads-paused') return "Uploads are paused. The server's disk is full. Try again later.";
  if (detail && NAMES_A_DOC.test(detail)) return null; // the proxy's own reason is better
  const quota = detail && /Bucket quota exceeded: (.+?) used \+ (.+?) upload > (.+?) limit/.exec(detail);
  if (quota) {
    return `This bucket is full: ${quota[1]} is used of ${quota[3]}, and this file needs ${quota[2]}. Delete objects or ask an administrator to raise the quota.`;
  }
  if (status === 0) return 'The proxy does not answer. Check the network connection and try again.';
  // A session that held good keys and now gets a wrong-key answer: the account is disabled (the S3 answer hides it; `whoami` says it).
  if (code !== undefined && SIGN_IN_CODES.has(code)) return isAccountDisabled() ? ADMIN_FAILURE.disabled.text : 'The access key or the secret key is wrong. Sign in again with valid credentials.';
  switch (code) {
    case NO_S3_KEYS_CODE:
      return NO_S3_KEYS_TEXT;
    case 'AccessDenied':
      return 'You do not have permission to do this. Ask an administrator for access.';
    case 'EntityTooLarge': {
      // The limit is the one the status poll last read (any session).
      const limit = queryClient.getQueryData<{ largest_file?: number }>(qk.storageStatus())?.largest_file;
      return limit ? `This file is too large. The limit is ${sizeWords(limit)}.` : 'This file is too large.';
    }
    case 'NoSuchKey':
      return 'The object does not exist. It was possibly deleted or moved.';
    case 'NoSuchUpload':
      return 'The upload is no longer known to the proxy. Start the upload again.';
    case 'PreconditionFailed':
      return 'The object changed while you worked on it. Reload and try again.';
    case 'SlowDown':
    case 'ServiceUnavailable':
      if (detail && !GENERIC_DETAIL.test(detail)) return null; // the proxy's own reason is better
      return 'The proxy is busy. Wait a moment and try again.';
    default:
      break;
  }
  const failure = adminFailureKind({ status, code, entity });
  if (failure === 'gone') return goneText(goneEntityOf({ status, code, entity }));
  if (failure && failure !== 'ended') return ADMIN_FAILURE[failure].text;
  const byStatus = status !== undefined ? STATUS_SENTENCE[status] : undefined;
  if (byStatus) return byStatus;
  if (status === 403 && (!detail || GENERIC_DETAIL.test(detail))) {
    return 'You do not have permission to do this. Ask an administrator for access.';
  }
  if (status === 502 || status === 504) {
    return 'A gateway between you and the proxy dropped the request. Try again; if it fails again, check the reverse-proxy time and size limits.';
  }
  return null;
}

/**
 * THE error-to-words rule: any failure becomes ONE plain sentence, without
 * the request path, the HTTP status, the error code, the request id or an
 * OS error number. Known shapes (a failed backend probe, a bad duration, a
 * full bucket, a denied or throttled S3 request, no network) get their own
 * sentence; otherwise the server's own text is the sentence, and with no
 * server text `fallback` is. The raw text goes in `details` whenever the
 * sentence leaves something out.
 */
export function plainError(err: unknown, fallback: string): PlainError {
  const facts = errorFacts(err);
  const raw = facts.raw || fallback;
  const withDetails = (text: string): PlainError => (text === raw ? { text } : { text, details: raw });
  const serverText = facts.detail ?? (facts.status === undefined && !facts.code ? facts.raw : undefined);
  if (serverText) {
    const known = knownErrorSentence(serverText);
    if (known) return withDetails(known);
  }
  const request = knownRequestSentence(facts);
  if (request) return withDetails(request);
  // The admin API sends a 5xx text only when it wrote it for the client (the rest is its generic text); an S3 InternalError's text is for the log.
  if (facts.code === 'internal' && facts.detail && SCRUBBED_DETAIL.test(facts.detail)) return withDetails('The proxy hit an internal error. The proxy log has the details.');
  if (facts.detail && facts.code !== 'InternalError' && !GENERIC_DETAIL.test(facts.detail)) return withDetails(asSentence(facts.detail));
  if (facts.status !== undefined || facts.code) return withDetails(asSentence(fallback));
  return { text: asSentence(raw) };
}
