// Pure logic of Settings › Request Rule Tester: the request body, field checks, and the server's answer in words. No React, no I/O.
import type { WhoamiResponse } from '../adminApi';
import { METHODS } from '../schemas/admissionSchema';
import { isIpv4, isIpv6 } from '../sourceIpField';
import { accessVerdict, type IamTrace } from './accessView';

export type TraceMethod = (typeof METHODS)[number];
export const TRACE_METHODS: Array<{ value: TraceMethod; label: string }> = METHODS.map((m) => ({ value: m, label: m }));

/** How the sample request is sent: no signature, a signature of no one in particular, or a signature of one IAM user (`user:<id>`). */
export type Sender = 'unsigned' | 'signed' | `user:${number}`;

export interface TraceForm {
  method: TraceMethod;
  bucket: string;
  key: string;
  query: string;
  ip: string;
  sender: Sender;
}

export const EMPTY_FORM: TraceForm = { method: 'GET', bucket: '', key: '', query: '', ip: '', sender: 'unsigned' };

/** The body of `POST /config/trace` (trace.rs TraceRequest). */
export interface TraceBody {
  method: string;
  path: string;
  authenticated: boolean;
  query?: string;
  source_ip?: string;
  user_id?: number;
}

type TraceDecision =
  | { decision: 'allow-anonymous'; matched: string }
  | { decision: 'continue'; matched?: string | null }
  | { decision: 'deny'; matched: string }
  | { decision: 'reject'; matched: string; status: number; message?: string | null };

export type AnonymousGrant =
  | { action: 'read'; bucket: string; key: string }
  | { action: 'list'; bucket: string; prefix: string }
  | { action: 'public-prefixes'; bucket: string };

/** The answer of `POST /config/trace` (trace.rs TraceResponse). */
export interface TraceAnswer {
  resolved: { method: string; bucket: string; key: string | null; list_prefix: string | null; authenticated: boolean; source_ip?: string | null };
  admission: TraceDecision;
  anonymous_grant?: AnonymousGrant | null;
  per_resource_rules?: boolean;
  listing_filtered?: boolean;
  iam?: IamTrace;
}

export type FieldName = 'bucket' | 'key' | 'query' | 'ip';

const userOf = (s: Sender): number | null => (s.startsWith('user:') ? Number(s.slice(5)) : null);

/** The error of each field, or none. Pure. */
export function traceErrors(f: TraceForm): Partial<Record<FieldName, string>> {
  const out: Partial<Record<FieldName, string>> = {};
  const bucket = f.bucket.trim();
  if (/[\s/]/.test(bucket)) out.bucket = 'A bucket name has no spaces and no /';
  if (!bucket && f.key) out.key = 'Enter the bucket of this key';
  const query = f.query.trim().replace(/^\?/, '');
  // The live path takes a presigned query as signed (middleware.rs extract_request_info); the trace takes only "Sent as".
  if (/(^|&)X-Amz-(Signature|Credential|Algorithm)=/i.test(query)) out.query = 'Remove the X-Amz- parameters and choose a signed sender: the test reads “Sent as”, not the query';
  const ip = f.ip.trim();
  if (ip && !isIpv4(ip) && !isIpv6(ip)) out.ip = 'Enter an IPv4 or IPv6 address, for example 203.0.113.5';
  return out;
}

/** The request body, or null while a field is wrong. Pure. */
export function traceBody(f: TraceForm): TraceBody | null {
  if (Object.keys(traceErrors(f)).length > 0) return null;
  const bucket = f.bucket.trim();
  const path = !bucket ? '/' : f.key ? `/${encodeURIComponent(bucket)}/${f.key.split('/').map(encodeURIComponent).join('/')}` : `/${encodeURIComponent(bucket)}`;
  const body: TraceBody = { method: f.method, path, authenticated: f.sender !== 'unsigned' };
  const query = f.query.trim().replace(/^\?/, '');
  if (query) body.query = query;
  if (f.ip.trim()) body.source_ip = f.ip.trim();
  const user = userOf(f.sender);
  if (user !== null) body.user_id = user;
  return body;
}

/** The choices of "Sent as": IAM users only when the proxy signs with IAM users (trace.rs refuses a user_id otherwise). */
export function senderOptions(mode: WhoamiResponse['mode'] | undefined, users: Array<{ id: number; name: string; enabled: boolean }>): Array<{ value: Sender; label: string }> {
  const base: Array<{ value: Sender; label: string }> = [
    { value: 'unsigned', label: 'Without a signature' },
    { value: 'signed', label: 'With a signature (no user chosen)' },
  ];
  if (mode !== 'iam') return base;
  return [...base, ...users.map((u) => ({ value: `user:${u.id}` as Sender, label: `Signed by ${u.name}${u.enabled ? '' : ' (disabled)'}` }))];
}

/** The caption of the address field. */
export function ipHint(sender: Sender): string {
  return userOf(sender) === null
    ? 'Empty: no address, so rules that name addresses do not match. A real request always has one'
    : 'Empty: your own address, as the proxy sees it';
}

type Tone = 'ok' | 'bad' | 'neutral';

/** One line of the answer: a title, its tone, and why. */
interface AnswerLine {
  label: string;
  title: string;
  tone: Tone;
  text: string;
}

/** The answer in words: the request rules' line, the line of the next step, and notes. Every line reads a server field. Pure. */
export interface AnswerWords {
  rules: AnswerLine;
  next: AnswerLine | null;
  notes: Array<{ label: string; text: string }>;
}

/** What an allow-without-authentication rule grants this request (grant.rs anonymous_grant). */
export function grantText(grant: AnonymousGrant | null | undefined): string {
  if (!grant) return 'The rule grants nothing for this request: it grants only a read (GET or HEAD) of one named object with no * or ? in its name, or a listing';
  switch (grant.action) {
    case 'read':
      return `The anonymous user may read ${grant.bucket}/${grant.key} (GET and HEAD), and nothing else`;
    case 'list':
      return grant.prefix
        ? `The anonymous user may list bucket ${grant.bucket} with the prefix ${grant.prefix}, and nothing else`
        : `The anonymous user may list bucket ${grant.bucket} without a prefix, and nothing else`;
    case 'public-prefixes':
      return `The anonymous user gets the public prefixes of bucket ${grant.bucket}: reads of the keys under them, and listings inside them`;
  }
}

/** The answer in words, from the server's fields only; `mode` is whoami's (null: not known), `query` the one sent. Pure. */
export function answerWords(a: TraceAnswer, mode: WhoamiResponse['mode'] | null, query = ''): AnswerWords {
  // CorsLayer is the outermost layer of the S3 router: it answers OPTIONS without calling admission (s3_router.rs).
  if (a.resolved.method === 'OPTIONS') return { rules: OPTIONS_LINE, next: null, notes: [] };
  const notes: AnswerWords['notes'] = [];
  const d = a.admission;
  const signed = a.resolved.authenticated;
  let rules: AnswerLine;
  let next: AnswerLine | null = null;
  switch (d.decision) {
    case 'deny':
      rules = { label: 'Request Rules', title: 'Denied', tone: 'bad', text: `The rule ${d.matched} denies it: 403 AccessDenied, before the signature check` };
      break;
    case 'reject':
      rules = {
        label: 'Request Rules',
        title: `Refused with ${d.status}`,
        tone: 'bad',
        text: `The rule ${d.matched} answers ${d.status}${d.message ? ` with the message “${d.message}”` : ''}, before the signature check`,
      };
      break;
    case 'allow-anonymous':
      // Open access passes every request before the anonymous branch (auth.rs): the rule changes nothing.
      if (mode === 'open') {
        rules = { label: 'Request Rules', title: 'Goes on', tone: 'neutral', text: `The rule ${d.matched} admits requests without authentication. Open access is on, so the request does not become the anonymous user` };
        next = openLine(a);
        break;
      }
      if (mode === null) {
        rules = { label: 'Request Rules', title: 'Allow rule matched', tone: 'neutral', text: `The rule ${d.matched} admits requests without authentication: under open access it changes nothing, else the request runs as the anonymous user. ${grantText(a.anonymous_grant)}` };
      } else {
        rules = { label: 'Request Rules', title: 'Admitted as the anonymous user', tone: 'neutral', text: `The rule ${d.matched} admits it as the anonymous user, with no signature check. ${grantText(a.anonymous_grant)}` };
      }
      next = anonymousStep(a, mode, query);
      if (signed && mode !== null) notes.push({ label: 'Signer', text: 'The request is signed, but it runs as the anonymous user: the signer’s own rules do not apply' });
      break;
    case 'continue':
      rules = {
        label: 'Request Rules',
        title: 'Goes on',
        tone: 'neutral',
        text: d.matched ? `The rule ${d.matched} lets it go on to the signature and permission checks` : 'No rule matches: it goes on to the signature and permission checks',
      };
      next = nextStep(a, mode, query);
      break;
  }
  if (!a.resolved.source_ip) notes.push({ label: 'Client Address', text: 'None: rules that name addresses did not match. A real request always has one' });
  if (a.listing_filtered) {
    notes.push({
      label: 'Listing',
      text:
        // Admission marks the listing in every mode, open access too (admission/middleware.rs, resource.rs lists_key).
        d.decision === 'allow-anonymous'
          ? 'The listing shows only the keys that an allow-without-authentication rule admits, and leaves out those a deny or reject rule refuses'
          : 'The listing leaves out the keys that a deny or reject rule refuses',
    });
  }
  if (a.per_resource_rules) notes.push({ label: 'Beyond the Path', text: 'The rules also judge what the request reaches beyond its path: a copy source, each key of a batch delete, the key of a form upload, each listed key. This answer is for the path alone' });
  return { rules, next, notes };
}

const OPTIONS_LINE: AnswerLine = {
  label: 'Request Rules',
  title: 'Answered before the rules',
  tone: 'neutral',
  text: 'The proxy answers every OPTIONS request itself (CORS) with 200 and no data, before the request rules, the signature and the user rules',
};
const OPEN_LINE: AnswerLine = { label: 'Next', title: 'No signature check', tone: 'neutral', text: 'Open access is on: the proxy checks no signature and no user rules' };
const SIGNED_OPEN_LINE: AnswerLine = {
  label: 'Next',
  title: 'Signature: test pair only',
  tone: 'neutral',
  text: 'Open access checks no user rules. A signed request passes only when its secret is the same as its access key (for example test/test); any other pair is refused with SignatureDoesNotMatch',
};
/** The next step under open access (s3s_hooks.rs get_secret_key: the secret is the access key). Pure. */
function openLine(a: TraceAnswer): AnswerLine {
  return a.resolved.authenticated ? SIGNED_OPEN_LINE : OPEN_LINE;
}
const ANONYMOUS_OPS = 'The anonymous user may run only GetObject, HeadObject, ListObjects and ListObjectsV2';
// Query names of a plain listing (s3s router: no other name turns a GET of a bucket into another operation).
const LIST_PARAMS = new Set(['list-type', 'prefix', 'delimiter', 'max-keys', 'marker', 'start-after', 'continuation-token', 'encoding-type', 'fetch-owner']);

/** A browser form upload: the form handler checks the form's own signature (form_post.rs form_post_bucket). Pure. */
function isFormUpload(a: TraceAnswer, query: string): boolean {
  const r = a.resolved;
  return r.method === 'POST' && Boolean(r.bucket) && !r.key && !query.trim().replace(/^\?/, '') && !r.authenticated;
}

const FORM_LINE: AnswerLine = {
  label: 'Next',
  title: 'Not tested',
  tone: 'neutral',
  text: 'A POST to a bucket with no query and no signature header is a browser form upload when its body is multipart/form-data. The form handler then checks the form’s own signature and policy, which this test does not see',
};

/** A signed POST to a bucket with no query: no form upload (it carries a signature header), and no other S3 operation. Pure. */
function isSignedBucketPost(a: TraceAnswer, query: string): boolean {
  const r = a.resolved;
  return r.method === 'POST' && Boolean(r.bucket) && !r.key && !query.trim().replace(/^\?/, '') && r.authenticated;
}

const SIGNED_POST_LINE: AnswerLine = {
  label: 'Next',
  title: 'Not tested',
  tone: 'neutral',
  text: 'A signed POST to a bucket with no query is no operation the user rules decide: a multipart/form-data body gets 400, because a browser form upload carries no signature header, and the S3 layer refuses any other body. This test does not see the body',
};

/** The steps before any signature check: a preflight and the connection probe pass in every mode. */
function passesUnsigned(a: TraceAnswer): AnswerLine | null {
  const label = 'Next';
  if (a.resolved.method === 'HEAD' && !a.resolved.bucket) return { label, title: 'No signature check', tone: 'neutral', text: 'HEAD / is a connection probe: the proxy answers it without a signature' };
  return null;
}

/** Which operation S3 reads: a plain object read or a plain listing, the only ones the anonymous user may run; null when the test cannot tell. Pure. */
function plainOperation(a: TraceAnswer, query: string): 'read' | 'list' | null {
  const r = a.resolved;
  const params = [...new URLSearchParams(query.trim().replace(/^\?/, ''))];
  if (!r.bucket) return null;
  if (r.key) return (r.method === 'GET' || r.method === 'HEAD') && params.length === 0 ? 'read' : null;
  if (r.method !== 'GET') return null;
  return params.every(([k, v]) => LIST_PARAMS.has(k) && (k !== 'list-type' || v === '2')) ? 'list' : null;
}

/** The step after an allow-without-authentication rule: what the anonymous user may run (s3s_hooks.rs ANONYMOUS_OPS). Never under open access. */
function anonymousStep(a: TraceAnswer, mode: WhoamiResponse['mode'] | null, query: string): AnswerLine {
  const label = 'Anonymous User';
  const r = a.resolved;
  const early = passesUnsigned(a);
  if (early) return early;
  if (mode === null) return { label: 'Next', title: 'Not known', tone: 'neutral', text: 'The sign-in mode of the proxy did not load: under open access the rule changes nothing, else the request runs as the anonymous user' };
  if (isFormUpload(a, query)) return FORM_LINE;
  if (!r.bucket || (r.method !== 'GET' && r.method !== 'HEAD')) return { label, title: 'Refused', tone: 'bad', text: `${ANONYMOUS_OPS}: 403 AccessDenied` };
  if (r.method === 'HEAD' && !r.key) return { label, title: 'Refused', tone: 'bad', text: `HEAD of a bucket is HeadBucket. ${ANONYMOUS_OPS}: 403 AccessDenied` };
  const op = plainOperation(a, query);
  if (op === null) return { label, title: 'Not known', tone: 'neutral', text: `With this query S3 can read another operation, such as ?acl, ?location or ?versions. ${ANONYMOUS_OPS}; the test names the result only for a plain read or listing` };
  const g = a.anonymous_grant;
  if (!g) return { label, title: 'Depends', tone: 'neutral', text: 'It passes only when a public prefix of the bucket covers this key' };
  if (g.action === 'public-prefixes') {
    return {
      label,
      title: 'Depends',
      tone: 'neutral',
      text: 'It passes for a read of a key under a public prefix, and for a listing whose prefix starts with one. A listing above every public prefix is refused; a bucket that is public as a whole has the empty prefix, so its root listing passes',
    };
  }
  if (g.action === 'read' && op === 'read') return { label, title: 'Passes', tone: 'ok', text: 'A plain read of the object the rule grants: the anonymous user may run it' };
  if (g.action === 'list' && op === 'list') return { label, title: 'Passes', tone: 'ok', text: 'A plain listing with the prefix the rule grants: the anonymous user may run it' };
  return { label, title: 'Not known', tone: 'neutral', text: `The rule grants another operation than this one. ${ANONYMOUS_OPS}; the test names the result only for a plain read or listing it grants` };
}

/** The step after a request that goes on: the server's IAM answer for a chosen user, else the rule of the sign-in mode. */
function nextStep(a: TraceAnswer, mode: WhoamiResponse['mode'] | null, query: string): AnswerLine {
  const label = 'Next';
  const early = passesUnsigned(a);
  if (early) return early;
  if (isSignedBucketPost(a, query)) return SIGNED_POST_LINE;
  if (a.iam) {
    const v = accessVerdict(a.iam);
    return { label: `Rules of ${a.iam.user}`, title: v.title, tone: v.allowed ? 'ok' : 'bad', text: v.text };
  }
  if (mode === null) return { label, title: 'Not known', tone: 'neutral', text: 'The sign-in mode of the proxy did not load, so the next step is not shown' };
  if (mode === 'open') return openLine(a);
  if (isFormUpload(a, query)) return FORM_LINE;
  if (!a.resolved.authenticated) return { label, title: 'Refused', tone: 'bad', text: 'A request without a signature is refused at the signature check: 403 AccessDenied' };
  if (mode === 'deny_all') return { label, title: 'Refused', tone: 'bad', text: 'No IAM user and no bootstrap credentials exist, so no signature can be valid' };
  return {
    label,
    title: 'Not tested',
    tone: 'neutral',
    text: mode === 'iam' ? 'The signature and the signer’s rules decide. Choose a user under “Sent as” to see that user’s answer' : 'The signature decides: only the bootstrap credentials are valid',
  };
}

/** The request the answer is for, as one line ("GET /b/k?prefix=x from 203.0.113.5, signed"). Pure. */
export function resolvedLine(a: TraceAnswer, query: string): string {
  const r = a.resolved;
  const path = !r.bucket ? '/' : r.key ? `/${r.bucket}/${r.key}` : `/${r.bucket}`;
  const q = query.trim().replace(/^\?/, '');
  return `${r.method} ${path}${q ? `?${q}` : ''} from ${r.source_ip || 'no address'}, ${r.authenticated ? 'signed' : 'not signed'}`;
}

/** The caption of the request fields. */
export const REQUEST_CAPTION = 'GET and HEAD are one read for a rule that names a bucket or a path. An empty bucket is the service root (GET / lists the buckets)';

/** The checks this test does not make, title and why; shown next to every answer. Pure. */
export const NOT_CHECKED: ReadonlyArray<{ title: string; text: string }> = [
  { title: 'Signature', text: 'The test sends no signature. A wrong secret, an expired presigned link or a replayed request is refused only by a real request' },
  { title: 'Sign-In Lockouts', text: 'After many failed signatures from one address and key, the proxy refuses that key from that address for a while' },
  { title: 'Bucket and Object', text: 'Whether they exist, maintenance jobs, backend health, quotas, free disk, and buckets that only replication writes. The proxy checks these after the signature' },
  { title: 'Client Address', text: 'The proxy uses the connection’s address. Only with DGP_TRUST_PROXY_HEADERS on and a connection from DGP_TRUSTED_PROXY_CIDRS does it read X-Forwarded-For, or X-Real-IP when there is no X-Forwarded-For. Enter the address the proxy sees' },
  { title: 'Anonymous Operations', text: 'A request that runs as the anonymous user may run only GetObject, HeadObject, ListObjects and ListObjectsV2. The test names the result only for a plain read or listing' },
  { title: 'Locked Configuration', text: 'While no key opens the configuration database, the proxy answers 503 to every S3 request that no deny or reject rule answers first. An OPTIONS request still gets 200' },
  { title: 'Other Instances', text: 'The test uses the rules this instance runs now. Each instance has its own rules' },
  { title: 'This Admin Interface', text: 'Its bulk copy, move and delete are not held to the request rules. Those of a user’s browser session are, for each object' },
];

/** Whether the server's IAM verdict applies: only to a request that goes on to the user rules. Pure. */
export function iamApplies(a: TraceAnswer, query: string): boolean {
  if (a.admission.decision !== 'continue') return false;
  return !passesUnsigned(a) && a.resolved.method !== 'OPTIONS' && !isSignedBucketPost(a, query);
}

/** The answer to copy: the server's JSON, without the IAM verdict the page does not show. Pure. */
export function copiedAnswer(a: TraceAnswer, query = ''): TraceAnswer {
  if (iamApplies(a, query)) return a;
  const { iam: _iam, ...rest } = a;
  return rest;
}
