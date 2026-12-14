import { describe, expect, test } from 'vitest';
import type { IamTrace } from '../next/accessView';
import { answerWords, EMPTY_FORM, grantText, ipHint, NOT_CHECKED, REQUEST_CAPTION, resolvedLine, senderOptions, traceBody, traceErrors, type TraceAnswer, type TraceForm } from '../next/traceView';

/**
 * The server facts every text of the Request Rule Tester comes from (checked in the source, file:line).
 * Each test row names the facts it holds to; the last test fails when a fact drives no text test.
 */
const FACTS = {
  liveChain: 'api/admin/config/trace.rs:219: the trace walks this instance’s live chain (state.admission_chain); no draft input',
  sameEvaluator: 'api/admin/config/trace.rs:235-244 + admission/middleware.rs:185-203: the same OwnedRequestInfo::from_raw and admission::evaluate as the live middleware',
  signedFlag: 'admission/middleware.rs:188: live "signed" = an Authorization header or a presigned query; trace.rs:38-41: the trace takes it only from `authenticated`',
  noIp: 'admission/evaluator.rs:234-241: a rule with source_ip_list does not match a request with no address (also a deny)',
  userIp: 'api/admin/config/trace.rs:222-225, 103-110: with a user_id, an empty address is the caller’s, by the live extraction',
  deny: 'admission/middleware.rs:107-138: deny answers 403 AccessDenied before SigV4',
  reject: 'admission/middleware.rs:140-162: reject answers the rule’s status and message before SigV4',
  allowAnon: 'api/auth.rs:1087-1112: an allow-anonymous decision mints $anonymous and skips the signer’s identity, signed or not',
  grant: 'admission/grant.rs:41-66: the grant is read-class only: GET/HEAD of one object, a LIST with its prefix, public prefixes; none for a write or a key with * or ?',
  defaultAnon: 'admission/evaluator.rs:246-262: an allow-anonymous rule without `authenticated` matches only unsigned requests',
  iamTrace: 'api/admin/config/trace.rs:114-196: with a user_id, iam = iam::decision::authorize of that user (the live authorization call)',
  iamUsersOnly: 'api/admin/config/trace.rs:276-286: user_id needs IAM users (IamState::Iam), else 400',
  open: 'api/auth.rs:1036-1050: open access passes every request after admission with no signature or user rules',
  unsigned: 'api/auth.rs:1138-1147, 603-617: without open access, a request with no Authorization header is refused 403 AccessDenied',
  preflight: 'api/auth.rs:1064-1066: OPTIONS passes with no signature',
  probe: 'api/auth.rs:1070-1073: HEAD / passes with no signature',
  denyAll: 'api/admin/auth.rs:786-793: deny_all = an empty IAM index: no key resolves, every signature fails',
  bootstrap: 'api/s3s_hooks.rs:42-48: in bootstrap mode only the bootstrap key has a secret',
  perResource: 'api/admin/config/trace.rs:247-265 + admission/resource.rs:1-15: copy sources, batch-delete keys, form keys and listed keys meet the chain again',
  listing: 'admission/resource.rs:11-13: a LIST drops keys a deny/reject refuses; an anonymous LIST shows only what an allow-anonymous rule admits',
  oneRead: 'admission/evaluator.rs:205-224: GET and HEAD are one read for a rule that names a bucket or a path_glob',
  afterSig: 'api/s3s_hooks.rs:95-150 + maintenance/gate.rs:1377: maintenance, backend health and write gates run after the signature is verified',
  sigByS3s: 'api/s3s_hooks.rs:23-64: s3s verifies every signature; the trace sends none',
  lockout: 'api/auth.rs:1114-1118: failed-signature lockouts per (address, key) run after the anonymous branch',
  proxyHeaders: 'rate_limiter.rs:533-560, 642-660: X-Forwarded-For counts only with DGP_TRUST_PROXY_HEADERS and a peer in DGP_TRUSTED_PROXY_CIDRS',
  adminBulk: 'api/admin/objects.rs:133-185: an admin GUI session’s bulk actions are Unrestricted; a user’s browser session is held to the chain per key',
  traceIamDefect: 'api/admin/config/trace.rs:141-147: trace_iam goes on to the user’s policy after an AllowAnonymous decision, while the live path runs it as $anonymous (server defect, reported)',
} as const;
type Fact = keyof typeof FACTS;
/** Facts that no text states, with the reason. */
const UNSTATED: Partial<Record<Fact, string>> = {
  sameEvaluator: 'the page claims no more than "the proxy answered"; the trace parity is the server’s',
  iamTrace: 'shown through accessVerdict (accessView.test.ts holds its words)',
};
const used = new Set<Fact>();
const uses = (...f: Fact[]) => {
  for (const x of f) used.add(x);
  return f.join(', ');
};

const form = (over: Partial<TraceForm> = {}): TraceForm => ({ ...EMPTY_FORM, ...over });
const answer = (over: Partial<TraceAnswer> & { admission: TraceAnswer['admission'] }): TraceAnswer => ({
  resolved: { method: 'GET', bucket: 'releases', key: 'v1.zip', list_prefix: null, authenticated: false, source_ip: '203.0.113.5' },
  anonymous_grant: null,
  per_resource_rules: false,
  listing_filtered: false,
  ...over,
});
const iam = (over: Partial<IamTrace> = {}): IamTrace => ({ user: 'dana', allowed: false, stage: 'policy', reason: 'no_allow', action: 'read', list_scope: null, rules: [], ...over });
const all = (w: ReturnType<typeof answerWords>) => [w.rules.title, w.rules.text, w.next?.title ?? '', w.next?.text ?? '', ...w.notes.map((n) => `${n.label}: ${n.text}`)].join('\n');

describe('traceBody: the request the server tests', () => {
  test.each([
    [uses('sameEvaluator'), 'an object path is encoded per segment', form({ bucket: 'releases', key: 'a b/c%d' }), { method: 'GET', path: '/releases/a%20b/c%25d', authenticated: false }],
    ['', 'no bucket: the service root', form(), { method: 'GET', path: '/', authenticated: false }],
    ['', 'a listing: the bucket and the query', form({ bucket: 'releases', query: '?prefix=builds/' }), { method: 'GET', path: '/releases', authenticated: false, query: 'prefix=builds/' }],
    [uses('signedFlag'), 'signed with no user', form({ bucket: 'b', sender: 'signed' }), { method: 'GET', path: '/b', authenticated: true }],
    [uses('userIp'), 'a user: user_id, and no address when empty', form({ bucket: 'b', sender: 'user:7' }), { method: 'GET', path: '/b', authenticated: true, user_id: 7 }],
    ['', 'an address', form({ bucket: 'b', ip: ' 2001:db8::1 ' }), { method: 'GET', path: '/b', authenticated: false, source_ip: '2001:db8::1' }],
  ])('[%s] %s', (_f, _n, f, body) => {
    expect(traceBody(f)).toEqual(body);
  });

  test.each([
    [uses('signedFlag'), 'a presigned query is refused: the trace reads only “Sent as”', form({ bucket: 'b', query: 'X-Amz-Signature=ab&X-Amz-Credential=x' }), 'query', 'choose a signed sender'],
    ['', 'a key with no bucket', form({ key: 'k' }), 'key', 'Enter the bucket'],
    ['', 'a bucket with a slash', form({ bucket: 'a/b' }), 'bucket', 'no /'],
    ['', 'a bad address', form({ ip: '999.1.1.1' }), 'ip', 'IPv4 or IPv6'],
  ])('[%s] %s', (_f, _n, f, field, text) => {
    expect(traceErrors(f)[field as 'query']).toContain(text);
    expect(traceBody(f)).toBeNull();
  });
});

describe('senderOptions and ipHint', () => {
  test(`[${uses('iamUsersOnly')}] users only in IAM mode; a disabled user says so`, () => {
    const users = [{ id: 3, name: 'dana', enabled: true }, { id: 4, name: 'old', enabled: false }];
    expect(senderOptions('bootstrap', users).map((o) => o.value)).toEqual(['unsigned', 'signed']);
    expect(senderOptions('open', users).map((o) => o.value)).toEqual(['unsigned', 'signed']);
    expect(senderOptions('iam', users).map((o) => o.label)).toEqual(['Without a signature', 'With a signature (no user chosen)', 'Signed by dana', 'Signed by old (disabled)']);
  });
  test(`[${uses('noIp', 'userIp')}] the address hint follows the sender`, () => {
    expect(ipHint('unsigned')).toContain('rules that name addresses do not match');
    expect(ipHint('user:3')).toContain('your own address');
  });
});

describe('answerWords: every verdict is a server field (facts in each row)', () => {
  // [facts, name, answer, mode, must contain, must not contain]
  const table: Array<[string, string, TraceAnswer, Parameters<typeof answerWords>[1], string[], string[]]> = [
    [uses('deny'), 'deny: the rule and 403, before the signature', answer({ admission: { decision: 'deny', matched: 'block-lan' } }), 'iam', ['Denied', 'block-lan', '403 AccessDenied, before the signature check'], ['Allowed']],
    [uses('reject'), 'reject: the status and the message', answer({ admission: { decision: 'reject', matched: 'maint', status: 503, message: 'Down for maintenance' } }), 'iam', ['Refused with 503', '“Down for maintenance”'], []],
    [uses('allowAnon', 'grant'), 'allow-anonymous read: what the anonymous user may do', answer({ admission: { decision: 'allow-anonymous', matched: 'pub' }, anonymous_grant: { action: 'read', bucket: 'releases', key: 'v1.zip' } }), 'iam', ['Allowed without authentication', 'may read releases/v1.zip (GET and HEAD), and nothing else'], ['Rules of']],
    [uses('grant'), 'allow-anonymous with no grant (a write): refused unless a public prefix allows it', answer({ admission: { decision: 'allow-anonymous', matched: 'pub' }, resolved: { method: 'PUT', bucket: 'b', key: 'k', list_prefix: null, authenticated: false, source_ip: '203.0.113.5' } }), 'iam', ['grants nothing for this request', 'refuses it unless a public prefix of the bucket allows it'], []],
    [uses('allowAnon', 'defaultAnon', 'traceIamDefect'), 'a signed request an allow rule admits: the signer’s rules do not apply, and the trace’s IAM answer is not shown', answer({ admission: { decision: 'allow-anonymous', matched: 'pub-signed' }, anonymous_grant: { action: 'read', bucket: 'releases', key: 'v1.zip' }, resolved: { method: 'GET', bucket: 'releases', key: 'v1.zip', list_prefix: null, authenticated: true, source_ip: '203.0.113.5' }, iam: iam() }), 'iam', ['runs as the anonymous user: the signer’s own rules do not apply'], ['Denied', 'No rule allows it']],
    [uses('iamTrace'), 'continue with a user: the server’s IAM verdict', answer({ admission: { decision: 'continue' }, resolved: { method: 'GET', bucket: 'releases', key: 'v1.zip', list_prefix: null, authenticated: true, source_ip: '198.51.100.9' }, iam: iam({ allowed: true, reason: 'allow_matched' }) }), 'iam', ['No rule matches', 'Allowed', 'A rule allows it'], []],
    [uses('unsigned'), 'continue, unsigned, not open: refused at the signature check', answer({ admission: { decision: 'continue', matched: 'go-on' } }), 'iam', ['The rule go-on lets it go on', 'Refused', '403 AccessDenied'], []],
    [uses('open'), 'continue under open access: no signature, no user rules', answer({ admission: { decision: 'continue' } }), 'open', ['Open access is on: the proxy checks no signature and no user rules'], ['Refused']],
    [uses('preflight'), 'OPTIONS: a preflight passes with no signature', answer({ admission: { decision: 'continue' }, resolved: { method: 'OPTIONS', bucket: 'b', key: null, list_prefix: null, authenticated: false, source_ip: '203.0.113.5' } }), 'iam', ['CORS preflight'], ['Refused']],
    [uses('probe'), 'HEAD /: a connection probe passes', answer({ admission: { decision: 'continue' }, resolved: { method: 'HEAD', bucket: '', key: null, list_prefix: null, authenticated: false, source_ip: '203.0.113.5' } }), 'iam', ['connection probe'], ['Refused']],
    [uses('denyAll'), 'deny_all, signed: no signature can be valid', answer({ admission: { decision: 'continue' }, resolved: { method: 'GET', bucket: 'b', key: 'k', list_prefix: null, authenticated: true, source_ip: '203.0.113.5' } }), 'deny_all', ['no signature can be valid'], []],
    [uses('bootstrap'), 'bootstrap, signed: only the bootstrap key; no verdict', answer({ admission: { decision: 'continue' }, resolved: { method: 'GET', bucket: 'b', key: 'k', list_prefix: null, authenticated: true, source_ip: '203.0.113.5' } }), 'bootstrap', ['Not tested', 'only the bootstrap credentials are valid'], ['Allowed', 'Refused']],
    [uses('iamUsersOnly'), 'IAM, signed with no user: no verdict, choose a user', answer({ admission: { decision: 'continue' }, resolved: { method: 'GET', bucket: 'b', key: 'k', list_prefix: null, authenticated: true, source_ip: '203.0.113.5' } }), 'iam', ['Not tested', 'Choose a user'], ['Allowed', 'Refused']],
    ['', 'mode unknown: says so, no verdict', answer({ admission: { decision: 'continue' } }), null, ['Not known'], ['Refused', 'Allowed']],
    [uses('noIp'), 'no address: rules that name addresses did not match', answer({ admission: { decision: 'continue' }, resolved: { method: 'GET', bucket: 'b', key: 'k', list_prefix: null, authenticated: false, source_ip: null } }), 'iam', ['rules that name addresses did not match. A real request always has one'], []],
    [uses('perResource'), 'per-resource rules: this answer is for the path alone', answer({ admission: { decision: 'continue' }, per_resource_rules: true }), 'iam', ['each key of a batch delete', 'This answer is for the path alone'], []],
    [uses('listing'), 'an anonymous listing: only what an allow rule admits', answer({ admission: { decision: 'allow-anonymous', matched: 'pub' }, anonymous_grant: { action: 'list', bucket: 'b', prefix: 'p/' }, listing_filtered: true }), 'iam', ['shows only the keys that an allow-without-authentication rule admits', 'with the prefix p/'], []],
    [uses('listing'), 'a signed listing: only refused keys are left out', answer({ admission: { decision: 'continue' }, listing_filtered: true }), 'iam', ['leaves out the keys that a deny or reject rule refuses'], ['shows only']],
  ];
  test.each(table)('[%s] %s', (_f, _n, a, mode, has, hasNot) => {
    const text = all(answerWords(a, mode));
    for (const h of has) expect(text).toContain(h);
    for (const h of hasNot) expect(text).not.toContain(h);
  });

  test(`[${uses('grant')}] the grant texts`, () => {
    expect(grantText({ action: 'list', bucket: 'b', prefix: '' })).toContain('without a prefix');
    expect(grantText({ action: 'public-prefixes', bucket: 'b' })).toContain('listings that show only those keys');
  });

  test('the answer names the request it is for', () => {
    expect(resolvedLine(answer({ admission: { decision: 'continue' } }), '?prefix=a/')).toBe('GET /releases/v1.zip?prefix=a/ from 203.0.113.5, not signed');
    expect(resolvedLine(answer({ admission: { decision: 'continue' }, resolved: { method: 'GET', bucket: '', key: null, list_prefix: null, authenticated: true, source_ip: null } }), '')).toBe('GET / from no address, signed');
  });
});

describe('NOT_CHECKED: what the trace does not cover, named next to every answer', () => {
  const text = NOT_CHECKED.map((c) => `${c.title}: ${c.text}`).join('\n');
  test.each([
    [uses('sigByS3s'), 'the signature', 'A wrong secret, an expired presigned link or a replayed request'],
    [uses('lockout'), 'lockouts', 'refuses that key from that address'],
    [uses('afterSig'), 'gates after the signature', 'maintenance jobs, backend health'],
    [uses('proxyHeaders'), 'the client address behind a reverse proxy', 'DGP_TRUST_PROXY_HEADERS'],
    [uses('liveChain'), 'the rules of this instance', 'the rules this instance runs now'],
    [uses('adminBulk'), 'the admin interface’s bulk actions', 'not held to the request rules'],
  ])('[%s] %s', (_f, _n, has) => {
    expect(text).toContain(has);
  });
});

test(`[${uses('oneRead')}] the request caption: GET and HEAD are one read`, () => {
  expect(REQUEST_CAPTION).toContain('GET and HEAD are one read for a rule that names a bucket or a path');
});

test('every server fact drives a text test, or says why no text states it', () => {
  const missing = (Object.keys(FACTS) as Fact[]).filter((f) => !used.has(f) && !UNSTATED[f]);
  expect(missing).toEqual([]);
});
