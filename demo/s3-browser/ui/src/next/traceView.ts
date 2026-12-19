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
  /** The `key` field of a browser form upload; used only by a POST to a bucket. */
  formKey: string;
}

export const EMPTY_FORM: TraceForm = { method: 'GET', bucket: '', key: '', query: '', ip: '', sender: 'unsigned', formKey: '' };

/** The body of `POST /config/trace` (trace.rs TraceRequest). */
export interface TraceBody {
  method: string;
  path: string;
  query?: string;
  source_ip?: string;
  user_id?: number;
  headers?: Record<string, string>;
  form_key?: string;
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

/** The layer that decides (trace.rs TraceStage, snake_case). */
export type TraceStage = 'cors' | 'input_limits' | 'admission' | 'auth_mode' | 'signature' | 'identity' | 'policy' | 'access' | 'head_probe' | 'router' | 'form_upload' | 'operation';

/** Where the live path stops; `status: null` = the trace cannot know (trace.rs TraceOutcome). */
export interface TraceOutcome {
  stage: TraceStage;
  status: number | null;
  reason: string;
}

/** The answer of `POST /config/trace` (trace.rs TraceResponse). */
export interface TraceAnswer {
  resolved: { method: string; bucket: string; key: string | null; list_prefix: string | null; authenticated: boolean; source_ip: string | null };
  admission: TraceDecision;
  anonymous_grant?: AnonymousGrant | null;
  per_resource_rules?: boolean;
  listing_filtered?: boolean;
  iam?: IamTrace;
  outcome: TraceOutcome;
}

export type FieldName = 'bucket' | 'key' | 'query' | 'ip' | 'formKey';

const userOf = (s: Sender): number | null => (s.startsWith('user:') ? Number(s.slice(5)) : null);

/** A SigV4 Authorization header with no real signature: the server reads it as "signed" (the trace cannot verify it). */
const SIGNED_HEADER = 'AWS4-HMAC-SHA256 Credential=TRACE/20260101/us-east-1/s3/aws4_request, SignedHeaders=host, Signature=0';

/** What a browser sends with a form upload: the server tells a form POST by its type, and refuses one without a length. */
const FORM_HEADERS = { 'content-type': 'multipart/form-data; boundary=trace', 'content-length': '1024' };

/** Whether the form asks for a browser form upload: a POST to a bucket with a form key. */
const formAsked = (f: TraceForm): boolean => f.method === 'POST' && Boolean(f.bucket.trim()) && !f.key && Boolean(f.formKey.trim());

/** The error of each field, or none. Pure. */
export function traceErrors(f: TraceForm): Partial<Record<FieldName, string>> {
  const out: Partial<Record<FieldName, string>> = {};
  const bucket = f.bucket.trim();
  if (/[\s/]/.test(bucket)) out.bucket = 'A bucket name has no spaces and no /';
  if (!bucket && f.key) out.key = 'Enter the bucket of this key';
  const ip = f.ip.trim();
  if (ip && !isIpv4(ip) && !isIpv6(ip)) out.ip = 'Enter an IPv4 or IPv6 address, for example 203.0.113.5';
  if (f.formKey.trim() && (f.method !== 'POST' || !bucket || f.key)) out.formKey = 'A form upload is a POST to a bucket with no key';
  return out;
}

/** The request body, or null while a field is wrong. Pure. */
export function traceBody(f: TraceForm): TraceBody | null {
  if (Object.keys(traceErrors(f)).length > 0) return null;
  const bucket = f.bucket.trim();
  const path = !bucket ? '/' : f.key ? `/${encodeURIComponent(bucket)}/${f.key.split('/').map(encodeURIComponent).join('/')}` : `/${encodeURIComponent(bucket)}`;
  const body: TraceBody = { method: f.method, path };
  const query = f.query.trim().replace(/^\?/, '');
  if (query) body.query = query;
  if (f.ip.trim()) body.source_ip = f.ip.trim();
  const user = userOf(f.sender);
  if (user !== null) body.user_id = user;
  const headers: Record<string, string> = {};
  // A form carries its own signature fields, never an Authorization header.
  if (formAsked(f)) {
    Object.assign(headers, FORM_HEADERS);
    body.form_key = f.formKey.trim();
  } else if (f.sender === 'signed') {
    headers.authorization = SIGNED_HEADER;
  }
  if (Object.keys(headers).length > 0) body.headers = headers;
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
export function ipHint(): string {
  return 'Empty: your own address, as the proxy sees it';
}

type Tone = 'ok' | 'bad' | 'neutral';

/** One line of the answer: a title, its tone, and why. */
interface AnswerLine {
  label: string;
  title: string;
  tone: Tone;
  text: string;
}

/** The answer in words: the request rules' line, the outcome, and notes. Every line reads a server field. */
export interface AnswerWords {
  rules: AnswerLine;
  outcome: AnswerLine;
  /** The server's IAM answer for the chosen user, when it gave one. */
  iam: AnswerLine | null;
  notes: Array<{ label: string; text: string }>;
}

/** Names of the stages (text only: the server decides the stage). */
const STAGE_TEXT: Record<TraceStage, string> = {
  cors: 'the preflight (CORS) layer',
  input_limits: 'the input limits',
  admission: 'the request rules',
  auth_mode: 'the sign-in mode',
  signature: 'the signature check',
  identity: 'the access key check',
  policy: 'the user rules',
  access: 'the anonymous access limit',
  head_probe: 'the connection probe',
  router: 'the request router',
  form_upload: 'the form upload handler',
  operation: 'the S3 operation',
};

/** Names of the reason slugs the server writes itself (text only). */
const REASON_TEXT: Record<string, string> = {
  preflight: 'the proxy answers every OPTIONS request itself',
  probe: 'HEAD / is a connection probe',
  'browser-root': 'a browser that opens the bare host goes to the admin UI (/_/)',
};

/** What an allow-without-authentication rule grants this request (grant.rs anonymous_grant). */
export function grantText(grant: AnonymousGrant | null | undefined): string {
  if (!grant) return 'The rule grants nothing for this request';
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

/** The line of the server's outcome: where the request stops, its status and why. `status: null` is shown as unknown, never guessed. Pure. */
export function outcomeLine(o: TraceOutcome): AnswerLine {
  const label = 'Outcome';
  const stage = STAGE_TEXT[o.stage] ?? o.stage;
  const reason = REASON_TEXT[o.reason] ?? o.reason;
  if (o.status === null) {
    if (o.stage === 'operation') return { label, title: 'Reaches the operation', tone: 'neutral', text: `Every check of this test lets it through. It reaches ${o.reason}, and the data decides what the operation answers` };
    if (o.stage === 'signature') return { label, title: 'The test cannot verify a signature', tone: 'neutral', text: `Stopped at ${stage}: ${o.reason}` };
    return { label, title: 'The test cannot tell', tone: 'neutral', text: `Stopped at ${stage}: ${o.reason}` };
  }
  return { label, title: `Answers ${o.status}`, tone: o.status < 400 ? 'ok' : 'bad', text: `Decided by ${stage}: ${reason}` };
}

/** The server's IAM answer for the chosen user, in words (accessVerdict holds the words). */
function iamLine(iam: IamTrace): AnswerLine {
  const v = accessVerdict(iam);
  return { label: `Rules of ${iam.user}`, title: v.title, tone: v.allowed ? 'ok' : 'bad', text: v.text };
}

/** The answer in words, from the server's fields only. Pure. */
export function answerWords(a: TraceAnswer): AnswerWords {
  const notes: AnswerWords['notes'] = [];
  const d = a.admission;
  let rules: AnswerLine;
  switch (d.decision) {
    case 'deny':
      rules = { label: 'Request Rules', title: 'Denied', tone: 'bad', text: `The rule ${d.matched} denies it` };
      break;
    case 'reject':
      rules = { label: 'Request Rules', title: `Refused with ${d.status}`, tone: 'bad', text: `The rule ${d.matched} answers ${d.status}${d.message ? ` with the message “${d.message}”` : ''}` };
      break;
    case 'allow-anonymous':
      rules = { label: 'Request Rules', title: 'Allow rule matched', tone: 'neutral', text: `The rule ${d.matched} admits requests without authentication. ${grantText(a.anonymous_grant)}` };
      break;
    case 'continue':
      rules = { label: 'Request Rules', title: 'Goes on', tone: 'neutral', text: d.matched ? `The rule ${d.matched} lets it go on` : 'No rule matches: it goes on' };
      break;
  }
  if (a.listing_filtered) {
    notes.push({
      label: 'Listing',
      text: d.decision === 'allow-anonymous'
        ? 'The listing shows only the keys that an allow-without-authentication rule admits, and leaves out those a deny or reject rule refuses'
        : 'The listing leaves out the keys that a deny or reject rule refuses',
    });
  }
  if (a.per_resource_rules) notes.push({ label: 'Beyond the Path', text: 'The rules also judge what the request reaches beyond its path: a copy source, each key of a batch delete, the key of a form upload, each listed key. This answer is for the path alone' });
  return { rules, outcome: outcomeLine(a.outcome), iam: a.iam ? iamLine(a.iam) : null, notes };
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
  { title: 'Signature', text: 'The test cannot verify a signature. A wrong secret, an expired presigned link or a replayed request is refused only by a real request' },
  { title: 'Sign-In Lockouts', text: 'After many failed signatures from one address and key, the proxy refuses that key from that address for a while' },
  { title: 'Bucket and Object', text: 'Whether they exist, maintenance jobs, backend health, quotas, free disk, and buckets that only replication writes. The proxy checks these after the signature' },
  { title: 'Client Address', text: 'The proxy uses the connection’s address. Only with DGP_TRUST_PROXY_HEADERS on and a connection from DGP_TRUSTED_PROXY_CIDRS does it read X-Forwarded-For, or X-Real-IP when there is no X-Forwarded-For. Enter the address the proxy sees' },
  { title: 'Other Instances', text: 'The test uses the rules this instance runs now. Each instance has its own rules' },
  { title: 'This Admin Interface', text: 'Its bulk copy, move and delete are not held to the request rules. Those of a user’s browser session are, for each object' },
];
