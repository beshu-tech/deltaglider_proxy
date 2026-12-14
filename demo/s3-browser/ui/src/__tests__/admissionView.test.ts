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
  ruleErrors,
  ruleFormOf,
  ruleRow,
  withoutRule,
  withRule,
} from '../next/admissionView';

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
    expect(ruleErrors({ ...f, name: 'r', action: 'reject', status: '599' }, [])).toEqual({});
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
  test('a rule with no method, address, bucket or key matches every request of its kind', () => {
    expect(isCatchAll(block('a', {}, 'deny'))).toBe(true);
    expect(isCatchAll(block('a', { authenticated: true }, 'deny'))).toBe(true);
    expect(isCatchAll(BAD_IPS)).toBe(false);
    expect(isCatchAll(block('a', { method: ['PUT'] }, 'deny'))).toBe(false);
    expect(isCatchAll(block('a', { bucket: 'x' }, 'deny'))).toBe(false);
    expect(isCatchAll(block('a', { path_glob: '*' }, 'deny'))).toBe(false);
    expect(effectiveSigned(block('a', {}, 'allow-anonymous'))).toBe('unsigned');
    expect(effectiveSigned(block('a', { authenticated: true }, 'allow-anonymous'))).toBe('signed');
  });

  test('deny everything: who gets 403, that Settings stays open, and which rules never match', () => {
    const t = catchAllText(block('stop', {}, 'deny'), ['maint', 'public-zips'], 2);
    expect(t).toBe(
      'Every S3 request gets a 403 Access Denied answer, the requests of the Objects view and of every S3 client included. ' +
        'Settings stay open: request rules do not check the admin pages, so you can change the rule here. ' +
        'These rules never match: maint, public-zips, 2 public-access rules',
    );
    expect(catchAllText(BAD_IPS, [], 0)).toBeNull();
  });

  test('reject every signed request: the status, and that the rules below still see unsigned ones', () => {
    expect(catchAllText(block('r', { authenticated: true }, { type: 'reject', status: 503 }), ['zips'], 1)).toBe(
      'Every signed S3 request gets a 503 answer, the requests of the Objects view and of every S3 client included. ' +
        'Settings stay open: request rules do not check the admin pages, so you can change the rule here. ' +
        'For a signed request these rules never match: zips',
    );
  });

  test('allow everything: every object readable without credentials (grant.rs), no write granted', () => {
    const t = catchAllText(block('open', {}, 'allow-anonymous'), [], 1);
    expect(t).toBe(
      'Every unsigned S3 request runs as the anonymous user: anyone can read and list every object of every bucket without credentials. The rule grants no write. ' +
        'For an unsigned request these rules never match: 1 public-access rule',
    );
    expect(catchAllText(block('open', { authenticated: true }, 'allow-anonymous'), [], 1)).toMatch(/^Every signed S3 request runs as the anonymous user instead of its own user.*With open access the rule changes nothing$/);
  });

  test('go to authentication for everything: the public-access rules no longer admit anyone', () => {
    expect(catchAllText(block('auth', {}, 'continue'), [], 3)).toBe('Every S3 request goes to authentication. These rules never match: 3 public-access rules');
    expect(catchAllText(block('auth', {}, 'continue'), [], 0)).toBe('Every S3 request goes to authentication');
  });

  test('delete: what the requests the rule matched get after it', () => {
    expect(deleteText(LIST, BAD_IPS, 0)).toBe('Requests that match it are no longer refused here. They go on to the 2 rules below it, then authentication. The change applies to the next request');
    expect(deleteText(LIST, ZIPS, 0)).toBe(
      'Unsigned requests that match it no longer get access without authentication. They go on to authentication, which refuses them unless the proxy has open access. No rule then admits unsigned requests. The change applies to the next request',
    );
    expect(deleteText(LIST, ZIPS, 1)).toBe(
      'Unsigned requests that match it no longer get access without authentication. They go on to the public-access rules, then authentication, which refuses them unless the proxy has open access. The change applies to the next request',
    );
    expect(deleteText([block('c', {}, 'continue'), MAINT], block('c', {}, 'continue'), 1)).toBe('Requests that match it are checked against the 1 rule below it and the public-access rules too. The change applies to the next request');
  });

  test('a move asks only when a request can match both rules and they do different things', () => {
    const allowAll = block('allow-all', {}, 'allow-anonymous');
    const denyAll = block('deny-all', {}, 'deny');
    expect(moveText(allowAll, denyAll, 'up')).toBe(
      'A request that matches both allow-all and deny-all then gets access as the anonymous user, without authentication (allow-all), not a 403 Access Denied answer (deny-all). The change applies to the next request',
    );
    expect(moveText(denyAll, allowAll, 'down')).toMatch(/^A request that matches both allow-all and deny-all then gets access as the anonymous user/);
    // Same action: the order changes no answer.
    expect(moveText(BAD_IPS, block('d2', { bucket: 'x' }, 'deny'), 'up')).toBeNull();
    // Other buckets, or signed against unsigned: no request matches both.
    expect(moveText(MAINT, ZIPS, 'down')).toBeNull();
    expect(moveText(block('s', { authenticated: true }, 'deny'), allowAll, 'up')).toBeNull();
    // Methods are not compared: a form POST is a POST and a PUT.
    expect(moveText(block('p', { method: ['POST'] }, 'deny'), block('q', { method: ['PUT'] }, 'continue'), 'up')).not.toBeNull();
  });
});
