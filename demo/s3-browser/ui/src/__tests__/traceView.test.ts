import { readFileSync } from 'node:fs';
import { describe, expect, test } from 'vitest';
import type { IamTrace } from '../next/accessView';
import { answerWords, EMPTY_FORM, grantText, ipHint, NOT_CHECKED, outcomeLine, REQUEST_CAPTION, resolvedLine, senderOptions, traceBody, traceErrors, type TraceAnswer, type TraceForm, type TraceOutcome } from '../next/traceView';

const form = (over: Partial<TraceForm> = {}): TraceForm => ({ ...EMPTY_FORM, ...over });
const outcome = (over: Partial<TraceOutcome> = {}): TraceOutcome => ({ stage: 'operation', status: null, reason: 'GetObject', ...over });
const answer = (over: Partial<TraceAnswer> = {}): TraceAnswer => ({
  resolved: { method: 'GET', bucket: 'releases', key: 'v1.zip', list_prefix: null, authenticated: false, source_ip: '203.0.113.5' },
  admission: { decision: 'continue' },
  anonymous_grant: null,
  per_resource_rules: false,
  listing_filtered: false,
  outcome: outcome(),
  ...over,
});
const iam = (over: Partial<IamTrace> = {}): IamTrace => ({ user: 'dana', allowed: false, stage: 'policy', reason: 'no_allow', action: 'read', list_scope: null, rules: [], ...over });
const all = (w: ReturnType<typeof answerWords>) => [w.rules.title, w.rules.text, w.outcome.title, w.outcome.text, w.iam?.title ?? '', w.iam?.text ?? '', ...w.notes.map((n) => `${n.label}: ${n.text}`)].join('\n');

describe('traceBody: the request the server tests', () => {
  test.each([
    ['an object path is encoded per segment', form({ bucket: 'releases', key: 'a b/c%d' }), { method: 'GET', path: '/releases/a%20b/c%25d' }],
    ['no bucket: the service root', form(), { method: 'GET', path: '/' }],
    ['a listing: the bucket and the query', form({ bucket: 'releases', query: '?prefix=builds/' }), { method: 'GET', path: '/releases', query: 'prefix=builds/' }],
    ['signed with no user: an Authorization header, no authenticated flag', form({ bucket: 'b', sender: 'signed' }), { method: 'GET', path: '/b', headers: { authorization: expect.stringMatching(/^AWS4-HMAC-SHA256 Credential=/) } }],
    ['a user: user_id and no header (the server signs for the user)', form({ bucket: 'b', sender: 'user:7' }), { method: 'GET', path: '/b', user_id: 7 }],
    ['an address', form({ bucket: 'b', ip: ' 2001:db8::1 ' }), { method: 'GET', path: '/b', source_ip: '2001:db8::1' }],
    ['a form upload: form_key and a multipart content type, no Authorization', form({ method: 'POST', bucket: 'b', formKey: 'up/k.txt', sender: 'signed' }), { method: 'POST', path: '/b', form_key: 'up/k.txt', headers: { 'content-type': expect.stringMatching(/^multipart\/form-data/), 'content-length': expect.stringMatching(/^[1-9]/) } }],
  ])('%s', (_n, f, body) => {
    expect(traceBody(f)).toEqual(body);
  });

  test('the body never carries the removed `authenticated` field', () => {
    for (const sender of ['unsigned', 'signed', 'user:3'] as const) expect(traceBody(form({ bucket: 'b', sender }))).not.toHaveProperty('authenticated');
  });

  test.each([
    ['a key with no bucket', form({ key: 'k' }), 'key', 'Enter the bucket'],
    ['a bucket with a slash', form({ bucket: 'a/b' }), 'bucket', 'no /'],
    ['a bad address', form({ ip: '999.1.1.1' }), 'ip', 'IPv4 or IPv6'],
    ['a form key on a GET', form({ bucket: 'b', formKey: 'k' }), 'formKey', 'POST to a bucket'],
  ])('%s', (_n, f, field, text) => {
    expect(traceErrors(f)[field as 'key']).toContain(text);
    expect(traceBody(f)).toBeNull();
  });

  test('a presigned query is no client error: the server reads it as signed', () => {
    expect(traceErrors(form({ bucket: 'b', query: 'X-Amz-Signature=ab&X-Amz-Credential=x' })).query).toBeUndefined();
  });
});

describe('senderOptions and ipHint', () => {
  test('users only in IAM mode; a disabled user says so', () => {
    const users = [{ id: 3, name: 'dana', enabled: true }, { id: 4, name: 'old', enabled: false }];
    expect(senderOptions('bootstrap', users).map((o) => o.value)).toEqual(['unsigned', 'signed']);
    expect(senderOptions('open', users).map((o) => o.value)).toEqual(['unsigned', 'signed']);
    expect(senderOptions('iam', users).map((o) => o.label)).toEqual(['Without a signature', 'With a signature (no user chosen)', 'Signed by dana', 'Signed by old (disabled)']);
  });
  test('an empty address is the caller’s', () => {
    expect(ipHint()).toContain('your own address');
  });
});

describe('outcomeLine: the verdict is the server’s outcome', () => {
  test.each([
    ['a refusal: status and reason', outcome({ stage: 'signature', status: 403, reason: 'AccessDenied' }), 'Answers 403', 'bad', ['the signature check', 'AccessDenied']],
    ['a rule that denies: the block name', outcome({ stage: 'admission', status: 403, reason: 'block-lan' }), 'Answers 403', 'bad', ['the request rules', 'block-lan']],
    ['a preflight: 200', outcome({ stage: 'cors', status: 200, reason: 'preflight' }), 'Answers 200', 'ok', ['preflight (CORS)', 'answers every OPTIONS']],
    ['the probe: 200', outcome({ stage: 'head_probe', status: 200, reason: 'probe' }), 'Answers 200', 'ok', ['connection probe']],
    ['a browser at the root: 302', outcome({ stage: 'router', status: 302, reason: 'browser-root' }), 'Answers 302', 'ok', ['the request router', 'goes to the admin UI']],
    ['a user’s rules refuse', outcome({ stage: 'policy', status: 403, reason: 'AccessDenied' }), 'Answers 403', 'bad', ['the user rules']],
  ] as const)('%s', (_n, o, title, tone, has) => {
    const l = outcomeLine(o);
    expect(l.title).toBe(title);
    expect(l.tone).toBe(tone);
    for (const h of has) expect(l.title + l.text).toContain(h);
  });

  test('status null at the operation: says it reaches the operation, no status', () => {
    const l = outcomeLine(outcome({ stage: 'operation', status: null, reason: 'GetObject' }));
    expect(l.title).toBe('Reaches the operation');
    expect(l.text).toContain('GetObject');
    expect(l.title + l.text).not.toMatch(/\b[1-5]\d\d\b/);
    expect(l.tone).toBe('neutral');
  });

  test('status null at the signature: says the trace cannot verify a signature, never a status', () => {
    const l = outcomeLine(outcome({ stage: 'signature', status: null, reason: 'the trace cannot verify a signature; give a user_id' }));
    expect(l.title).toBe('The test cannot verify a signature');
    expect(l.tone).toBe('neutral');
    expect(l.title + l.text).not.toMatch(/\b[1-5]\d\d\b/);
  });

  test('status null at another stage: not known', () => {
    expect(outcomeLine(outcome({ stage: 'form_upload', status: null, reason: 'give the form_key' })).title).toBe('The test cannot tell');
  });
});

describe('answerWords: the rules line and the notes read server fields', () => {
  test.each([
    ['deny', answer({ admission: { decision: 'deny', matched: 'block-lan' } }), ['Denied', 'block-lan'], ['Allowed']],
    ['reject: the status and the message', answer({ admission: { decision: 'reject', matched: 'maint', status: 503, message: 'Down for maintenance' } }), ['Refused with 503', '“Down for maintenance”'], []],
    ['allow-anonymous read: what the rule grants, no verdict of the page', answer({ admission: { decision: 'allow-anonymous', matched: 'pub' }, anonymous_grant: { action: 'read', bucket: 'releases', key: 'v1.zip' } }), ['Allow rule matched', 'may read releases/v1.zip (GET and HEAD), and nothing else'], ['Passes', 'Admitted as the anonymous user']],
    ['continue with a rule', answer({ admission: { decision: 'continue', matched: 'go-on' } }), ['The rule go-on lets it go on'], []],
    ['continue with no rule', answer(), ['No rule matches'], []],
    ['per-resource rules: this answer is for the path alone', answer({ per_resource_rules: true }), ['each key of a batch delete', 'This answer is for the path alone'], []],
    ['an anonymous listing: only what an allow rule admits', answer({ admission: { decision: 'allow-anonymous', matched: 'pub' }, anonymous_grant: { action: 'list', bucket: 'b', prefix: 'p/' }, listing_filtered: true }), ['shows only the keys that an allow-without-authentication rule admits', 'with the prefix p/'], []],
    ['a signed listing: only refused keys are left out', answer({ listing_filtered: true }), ['leaves out the keys that a deny or reject rule refuses'], ['shows only']],
  ])('%s', (_n, a, has, hasNot) => {
    const text = all(answerWords(a));
    for (const h of has) expect(text).toContain(h);
    for (const h of hasNot) expect(text).not.toContain(h);
  });

  test('the outcome line is the server’s, whatever the rules line says', () => {
    const w = answerWords(answer({ admission: { decision: 'continue' }, outcome: outcome({ stage: 'access', status: 403, reason: 'AccessDenied' }), iam: iam() }));
    expect(w.outcome.title).toBe('Answers 403');
    expect(w.outcome.text).toContain('the anonymous access limit');
  });

  test('the server’s IAM answer is shown with its verdict, and only when the server gave one', () => {
    expect(answerWords(answer()).iam).toBeNull();
    const w = answerWords(answer({ iam: iam({ allowed: true, reason: 'allow_matched' }) }));
    expect(w.iam).toMatchObject({ label: 'Rules of dana', tone: 'ok' });
  });

  test('the grant texts', () => {
    expect(grantText({ action: 'list', bucket: 'b', prefix: '' })).toContain('without a prefix');
    expect(grantText({ action: 'public-prefixes', bucket: 'b' })).toContain('listings inside them');
    expect(grantText(null)).toBe('The rule grants nothing for this request');
  });

  test('the answer names the request it is for', () => {
    expect(resolvedLine(answer(), '?prefix=a/')).toBe('GET /releases/v1.zip?prefix=a/ from 203.0.113.5, not signed');
    expect(resolvedLine(answer({ resolved: { method: 'GET', bucket: '', key: null, list_prefix: null, authenticated: true, source_ip: null } }), '')).toBe('GET / from no address, signed');
  });
});

describe('NOT_CHECKED and the caption', () => {
  const text = NOT_CHECKED.map((c) => `${c.title}: ${c.text}`).join('\n');
  test.each([
    ['the signature', 'The test cannot verify a signature'],
    ['lockouts', 'refuses that key from that address'],
    ['gates after the signature', 'maintenance jobs, backend health'],
    ['the client address behind a reverse proxy', 'DGP_TRUST_PROXY_HEADERS'],
    ['the rules of this instance', 'the rules this instance runs now'],
    ['the admin interface’s bulk actions', 'not held to the request rules'],
  ])('%s', (_n, has) => {
    expect(text).toContain(has);
  });
  test('the page lists no check the server now makes', () => {
    expect(text).not.toContain('Anonymous Operations');
    expect(text).not.toContain('Locked Configuration');
  });
  test('GET and HEAD are one read', () => {
    expect(REQUEST_CAPTION).toContain('GET and HEAD are one read for a rule that names a bucket or a path');
  });
});

// Done when (#220): the page holds no model of the live decision; the server's `outcome` is the verdict.
describe('traceView.ts holds no model of the live decision', () => {
  const source = readFileSync(new URL('../next/traceView.ts', import.meta.url), 'utf8');
  test.each([
    'plainOperation',
    'anonymousStep',
    'nextStep',
    'openLine',
    'passesUnsigned',
    'isFormUpload',
    'isSignedBucketPost',
    'iamApplies',
    'copiedAnswer',
    'OPTIONS_LINE',
    'OPEN_LINE',
    'SIGNED_OPEN_LINE',
    'FORM_LINE',
    'SIGNED_POST_LINE',
    'LIST_PARAMS',
    'ANONYMOUS_OPS',
  ])('does not name %s', (name) => {
    expect(source).not.toMatch(new RegExp(`\\b${name}\\b`));
  });
  test('does not read the sign-in mode or the method to predict an answer', () => {
    expect(source).not.toMatch(/mode === '(open|deny_all|bootstrap|iam)'/);
    expect(source).not.toMatch(/method === '(OPTIONS|HEAD|GET)'/);
  });
});
