import { describe, expect, test } from 'vitest';
import type { AdmissionBlock } from '../adminApi';
import {
  blockOf,
  catchAllText,
  deleteText,
  effectiveSigned,
  isCatchAll,
  moved,
  moveText,
  publicRules,
  ruleChangeText,
  deleteEffect,
  ruleErrors,
  SIGNED_ALLOW,
  ruleFormOf,
  ruleRow,
  withoutRule,
  withRule,
} from '../next/admissionView';
import { REFUSES_EVERY_REQUEST } from '../schemas/admissionSchema';

const block = (name: string, match: AdmissionBlock['match'], action: AdmissionBlock['action']): AdmissionBlock => ({ name, match, action });
const BAD_IPS = block('deny-bad-ips', { source_ip_list: ['203.0.113.5', '198.51.100.0/24'] }, 'deny');
const MAINT = block('maint', { bucket: 'builds' }, { type: 'reject', status: 503, message: 'Back soon' });
const ZIPS = block('public-zips', { bucket: 'releases', path_glob: '*.zip' }, 'allow-anonymous');
const LIST = [BAD_IPS, MAINT, ZIPS];

describe('rows', () => {
  test('a row names the action and every condition; no condition reads "every request"', () => {
    expect(ruleRow(BAD_IPS)).toEqual({ title: 'deny-bad-ips', subtitle: 'Deny (403) · from 2 addresses' });
    expect(ruleRow(MAINT).subtitle).toBe('Reject (503) · bucket builds');
    // evaluator.rs request_facts_match: allow-anonymous with no choice matches unsigned requests only.
    expect(ruleRow(ZIPS).subtitle).toBe('Allow without authentication · bucket releases · keys *.zip · unsigned only');
    expect(ruleRow(block('all', { method: ['PUT', 'DELETE'], authenticated: true }, 'continue')).subtitle).toBe('Go to authentication · PUT, DELETE · signed only');
    expect(ruleRow(block('x', {}, 'deny')).subtitle).toBe('Deny (403) · every request');
  });

  test('public-access rules: one per bucket with public prefixes, in the server order (lowercase name, byte order)', () => {
    const rows = publicRules({ b10: { public_prefixes: ['docs/'] }, B2: { public_prefixes: [''] }, private: {} } as never);
    expect(rows.map((r) => r.name)).toEqual(['public-prefix:b10', 'public-prefix:b2']);
    expect(rows[1]).toEqual({ name: 'public-prefix:b2', bucket: 'B2', subtitle: 'Unsigned reads and listings · the whole bucket' });
  });
});

describe('the rule form', () => {
  test('a rule survives the form unchanged', () => {
    for (const b of [...LIST, block('both', { method: ['GET', 'HEAD'], authenticated: false }, 'continue')]) expect(blockOf(ruleFormOf(b))).toEqual(b);
  });

  test('empty fields set no condition; a reject with no message sends none', () => {
    const f = { ...ruleFormOf(null), name: ' r1 ', bucket: ' ', glob: '', ips: '\n', action: 'reject' as const, status: '429', message: ' ' };
    expect(blockOf(f)).toEqual({ name: 'r1', match: {}, action: { type: 'reject', status: 429 } });
  });

  test('the errors follow the server rules (spec.rs validate); a name is unique as typed', () => {
    const f = ruleFormOf(null);
    expect(ruleErrors(f, []).name).toBe('Enter a name');
    expect(ruleErrors({ ...f, name: 'a b' }, []).name).toBe('Use letters, digits and _ : . - only');
    expect(ruleErrors({ ...f, name: 'public-prefix:x' }, []).name).toMatch(/public-access rules/);
    expect(ruleErrors({ ...f, name: 'maint' }, ['maint']).name).toBe('A rule named maint exists');
    expect(ruleErrors({ ...f, name: 'Maint' }, ['maint']).name).toBeUndefined();
    expect(ruleErrors({ ...f, name: 'r', ips: '10.0.0.0/33' }, []).ips).toMatch(/^Line 1: "10.0.0.0\/33" has a network size/);
    expect(ruleErrors({ ...f, name: 'r', action: 'reject', status: '302' }, []).status).toBe('Enter a status from 400 to 599');
    expect(ruleErrors({ ...f, name: 'r', action: 'reject', status: '599', glob: '**' }, [])).toEqual({});
    expect(ruleErrors({ ...f, name: 'r', action: 'allow-anonymous', signed: 'signed' }, []).signed).toBe(SIGNED_ALLOW);
    for (const signed of ['any', 'unsigned'] as const) expect(ruleErrors({ ...f, name: 'r', action: 'allow-anonymous', signed }, [])).toEqual({});
    expect(ruleErrors({ ...f, name: 'r', action: 'deny', signed: 'signed' }, [])).toEqual({});
  });

  // R34-4: a name alone saved "Deny · every request" and refused all S3 traffic.
  test('a rule that refuses requests needs a condition; every request is chosen with the key pattern **', () => {
    const f = { ...ruleFormOf(null), name: 'r' };
    expect(ruleErrors(f, []).match).toBe(REFUSES_EVERY_REQUEST);
    expect(REFUSES_EVERY_REQUEST).toMatch(/refuses every S3 request/);
    expect(ruleErrors({ ...f, action: 'reject', status: '503' }, []).match).toBe(REFUSES_EVERY_REQUEST);
    for (const one of [{ bucket: 'b' }, { glob: '**' }, { methods: ['PUT' as const] }, { ips: '10.0.0.1' }, { signed: 'unsigned' as const }]) {
      expect(ruleErrors({ ...f, ...one }, []).match, JSON.stringify(one)).toBeUndefined();
    }
    for (const action of ['allow-anonymous', 'continue'] as const) expect(ruleErrors({ ...f, action }, []).match).toBeUndefined();
  });

  test('a rule that already refuses every request can be edited without a condition', () => {
    const held = block('maint-all', {}, { type: 'reject', status: 503, message: 'Back soon' });
    const f = { ...ruleFormOf(held), message: 'Back at noon' };
    expect(ruleErrors(f, [], held).match).toBeUndefined();
    expect(ruleErrors(f, [])).toHaveProperty('match');
  });
});

describe('list edits keep the order and touch only the rule the user saw', () => {
  test('add appends; a taken name adds nothing', () => {
    const n = block('new', {}, 'continue');
    expect(withRule(LIST, null, n)).toEqual([...LIST, n]);
    expect(withRule(LIST, null, { ...n, name: 'maint' })).toBeNull();
  });

  test('edit replaces in place, also under a new name; a rule that changed since is not overwritten', () => {
    const next = { ...MAINT, name: 'maint-2', match: { bucket: 'nightly' } };
    expect(withRule(LIST, MAINT, next)).toEqual([BAD_IPS, next, ZIPS]);
    expect(withRule(LIST, MAINT, { ...MAINT, name: 'public-zips' })).toBeNull();
    const changed = [BAD_IPS, { ...MAINT, action: 'deny' as const }, ZIPS];
    expect(withRule(changed, MAINT, next)).toBeNull();
  });

  test('delete removes the one rule; gone or changed: nothing', () => {
    expect(withoutRule(LIST, MAINT)).toEqual([BAD_IPS, ZIPS]);
    expect(withoutRule([BAD_IPS, ZIPS], MAINT)).toBeNull();
    expect(withoutRule(LIST, { ...MAINT, match: {} })).toBeNull();
  });

  test('move swaps with the neighbour the user saw, and nothing else', () => {
    expect(moved(LIST, MAINT, BAD_IPS, 'up')).toEqual([MAINT, BAD_IPS, ZIPS]);
    expect(moved(LIST, MAINT, ZIPS, 'down')).toEqual([BAD_IPS, ZIPS, MAINT]);
    expect(moved(LIST, BAD_IPS, ZIPS, 'up')).toBeNull();
    // Another admin put a rule between them: the move would cross it.
    const other = block('other', {}, 'continue');
    expect(moved([BAD_IPS, other, MAINT, ZIPS], MAINT, BAD_IPS, 'up')).toBeNull();
    expect(moved(LIST, ZIPS, MAINT, 'down')).toBeNull();
  });
});

describe('the words of a dangerous change', () => {
  const ALL7 = ['GET', 'HEAD', 'PUT', 'POST', 'DELETE', 'PATCH', 'OPTIONS'];
  // Each condition that covers all counts as none: every key (globset), both /0 networks, every method (or a read, for allow).
  test.each([
    [{}, 'deny', true],
    [{ authenticated: true }, 'deny', true],
    [{ path_glob: '*' }, 'deny', true],
    [{ path_glob: '**' }, 'allow-anonymous', true],
    [{ path_glob: '*' }, 'allow-anonymous', true],
    [{ path_glob: '**/*' }, 'allow-anonymous', true],
    [{ path_glob: '*/**' }, 'allow-anonymous', false],
    [{ path_glob: '/**' }, 'deny', false],
    [{ method: ['GET', 'HEAD'] }, 'allow-anonymous', true],
    [{ method: ['GET'] }, 'allow-anonymous', true],
    [{ method: ['PUT'] }, 'allow-anonymous', false],
    [{ method: ALL7 }, 'deny', true],
    [{ method: ALL7.slice(1) }, 'deny', false],
    [{ method: ['GET', 'HEAD'] }, 'deny', false],
    [{ source_ip_list: ['0.0.0.0/0', '::/0'] }, 'deny', true],
    [{ source_ip_list: ['0.0.0.0/0'] }, 'deny', false],
    [{ source_ip_list: ['203.0.113.5', '198.51.100.0/24'] }, 'deny', false],
    [{ bucket: 'x' }, 'deny', false],
    [{ bucket: '*' }, 'deny', false],
  ] as const)('isCatchAll(%j, %s) is %s', (match, action, want) => {
    expect(isCatchAll(block('a', match as AdmissionBlock['match'], action))).toBe(want);
  });

  test('which requests a rule can match by signature', () => {
    expect(effectiveSigned(block('a', {}, 'allow-anonymous'))).toBe('unsigned');
    expect(effectiveSigned(block('a', { authenticated: true }, 'allow-anonymous'))).toBe('signed');
  });

  test('deny everything: who gets 403, what skips the rules, that Settings stays open, and which rules never match', () => {
    const t = catchAllText(block('stop', {}, 'deny'), ['maint', 'public-zips'], 2);
    expect(t).toBe(
      'Every S3 request gets a 403 Access Denied answer: S3 clients, presigned and share links, and the Objects view included. ' +
        // demo.rs:384-401, objects.rs:151: Unrestricted for an admin or open-access session.
        'Only the admin API’s object routes skip the rules for an admin session or with open access: bulk copy, move and delete jobs, ZIP download, full listing and search. ' +
        'Settings stay open: request rules do not check the admin pages, so you can change the rule here. ' +
        'These rules never match: maint, public-zips, 2 public-access rules',
    );
    expect(catchAllText(BAD_IPS, [], 0)).toBeNull();
    expect(catchAllText(block('stop', { method: ALL7, source_ip_list: ['0.0.0.0/0', '::/0'] }, 'deny'), [], 0)).toMatch(/^Every S3 request gets a 403/);
  });

  test('reject every signed request: the status, and that the public-access rules still see unsigned ones', () => {
    expect(catchAllText(block('r', { authenticated: true }, { type: 'reject', status: 503 }), ['zips'], 1)).toMatch(/^Every signed S3 request gets a 503 answer: .*For a signed request these rules never match: zips$/);
  });

  test('allow everything: every object readable without credentials (grant.rs), no write', () => {
    expect(catchAllText(block('open', { path_glob: '**' }, 'allow-anonymous'), [], 1)).toBe(
      'Every unsigned S3 request runs as the anonymous user: anyone can read and list every object of every bucket without credentials. The rule grants no write. ' +
        'For an unsigned request these rules never match: 1 public-access rule',
    );
  });

  test('go to authentication for everything: the public-access rules no longer admit anyone', () => {
    expect(catchAllText(block('auth', {}, 'continue'), [], 3)).toBe('Every S3 request goes to authentication. These rules never match: 3 public-access rules');
    expect(catchAllText(block('auth', {}, 'continue'), [], 0)).toBe('Every S3 request goes to authentication');
  });

  test('an allow rule with no bucket always says that every bucket gets readable', () => {
    expect(ruleChangeText([], null, block('zips', { path_glob: '*.zip' }, 'allow-anonymous'), [])).toMatch(
      /^This rule names no bucket: in every bucket, unsigned reads of keys that match \*\.zip get access without authentication\. /,
    );
    expect(ruleChangeText([], null, block('w', { method: ['PUT'] }, 'allow-anonymous'), [])).toBeNull();
    // An unchanged rule saves quietly.
    const all = block('all', {}, 'allow-anonymous');
    expect(ruleChangeText([all], all, all, [])).toBeNull();
  });

  test('delete a deny: where its requests go, and what then gets readable', () => {
    expect(deleteText(LIST, BAD_IPS, [])).toBe(
      'Requests that match it then get access without authentication through public-zips, or are refused by maint, or go to authentication. ' +
        'Unsigned reads and listings in bucket releases that match public-zips then get access without authentication; before, deny-bad-ips refused them. The change applies to the next request',
    );
    const deny = block('deny-secrets', { bucket: 'secrets' }, 'deny');
    const all = block('open', { path_glob: '**' }, 'allow-anonymous');
    expect(deleteText([deny, all], deny, [])).toBe(
      'Requests that match it then get access without authentication through open, or go to authentication. ' +
        'Unsigned reads and listings in bucket secrets that match open then get access without authentication; before, deny-secrets refused them. ' +
        'The change applies to the next request',
    );
  });

  test('delete an allow: refused only when nothing later admits the reads; a later rule is named', () => {
    const rel = block('pub-rel', { bucket: 'releases' }, 'allow-anonymous');
    const all = block('pub-all', { path_glob: '**' }, 'allow-anonymous');
    expect(deleteText([rel, all], rel, [])).toBe('Unsigned reads that match it then get access without authentication through pub-all. The change applies to the next request');
    expect(deleteText(LIST, ZIPS, [])).toBe(
      'Unsigned reads that match it then go to authentication, which refuses an unsigned request unless the proxy has open access. The change applies to the next request',
    );
    expect(deleteText(LIST, ZIPS, [{ name: 'public-prefix:releases', bucket: 'releases' }])).toBe(
      'Unsigned reads that match it then get access without authentication through public-prefix:releases, or go to authentication, which refuses an unsigned request unless the proxy has open access. The change applies to the next request',
    );
  });

  test('delete a rule that decides nothing: rules above it decide', () => {
    const c = block('c', { bucket: 'builds' }, 'continue');
    expect(deleteText([block('all', {}, 'deny'), c], c, [])).toBe('No request gets another answer. The change applies to the next request');
  });

  test('a move asks when a request can match both rules and they do different things, and names what gets readable', () => {
    const allowAll = block('allow-all', {}, 'allow-anonymous');
    const denyAll = block('deny-all', {}, 'deny');
    expect(moveText([denyAll, allowAll], allowAll, denyAll, 'up', [])).toBe(
      'A request that matches both allow-all and deny-all then gets access as the anonymous user, without authentication (allow-all), not a 403 Access Denied answer (deny-all). ' +
        'Unsigned reads and listings in every bucket that no rule names that match allow-all then get access without authentication; before, deny-all refused them. ' +
        'The change applies to the next request',
    );
    expect(moveText([denyAll, allowAll], denyAll, allowAll, 'down', [])).toMatch(/^A request that matches both allow-all and deny-all then gets access as the anonymous user/);
    // Same action: the order changes no answer.
    const d2 = block('d2', { bucket: 'x' }, 'deny');
    expect(moveText([BAD_IPS, d2], d2, BAD_IPS, 'up', [])).toBeNull();
    // Other buckets, or signed against unsigned: no request matches both.
    expect(moveText(LIST, MAINT, ZIPS, 'down', [])).toBeNull();
    const s = block('s', { authenticated: true }, 'deny');
    expect(moveText([allowAll, s], s, allowAll, 'up', [])).toBeNull();
    // Methods are not compared: a form POST is a POST and a PUT.
    const p = block('p', { method: ['POST'] }, 'deny');
    const q = block('q', { method: ['PUT'] }, 'continue');
    expect(moveText([q, p], p, q, 'up', [])).not.toBeNull();
  });
});

describe('the effect a write checks again', () => {
  test('two effects with the same words but other addresses are not the same effect', () => {
    const d = block('d', { bucket: 's' }, 'deny');
    const narrow = block('x', { bucket: 's', source_ip_list: ['10.0.0.0/8'] }, 'allow-anonymous');
    const wide = block('x', { bucket: 's', source_ip_list: ['192.168.0.0/16'] }, 'allow-anonymous');
    const a = deleteEffect([d, narrow], d, []);
    const b = deleteEffect([d, wide], d, []);
    expect(a.text).toBe(b.text);
    expect(a.key).not.toBe(b.key);
  });
  test('the order of unrelated rules does not change the effect', () => {
    const pub = [{ name: 'public-prefix:docs', bucket: 'docs' }];
    expect(deleteEffect(LIST, BAD_IPS, pub).key).toBe(deleteEffect([BAD_IPS, ZIPS, MAINT], BAD_IPS, pub).key);
    // A signed-only deny and an unsigned-only allow never compete: their order changes no answer.
    const d = block('d', { bucket: 's' }, 'deny');
    const sig = block('sig', { authenticated: true, source_ip_list: ['10.0.0.0/8'] }, 'deny');
    const zip = block('zip', { path_glob: '*.zip' }, 'allow-anonymous');
    expect(deleteEffect([d, sig, zip], d, []).key).toBe(deleteEffect([d, zip, sig], d, []).key);
  });
});
