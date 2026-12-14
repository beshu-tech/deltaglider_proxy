import { describe, expect, test } from 'vitest';
import type { AdmissionBlock } from '../adminApi';
import { compare, exposureLines, matchesAllKeys, matchesEveryAddress, type PublicGrant } from '../next/admissionEffect';
import { deleteText, moveText, ruleChangeText } from '../next/admissionView';

const b = (name: string, match: AdmissionBlock['match'], action: AdmissionBlock['action']): AdmissionBlock => ({ name, match, action });
const DENY_SECRETS = b('deny-secrets', { bucket: 'secrets' }, 'deny');
const CONT_SECRETS = b('auth-secrets', { bucket: 'secrets' }, 'continue');
const OPEN = b('open', { path_glob: '**' }, 'allow-anonymous');
const REL = b('pub-rel', { bucket: 'releases' }, 'allow-anonymous');
const PUB: PublicGrant[] = [{ name: 'public-prefix:site', bucket: 'site' }];

describe('conditions that cover all', () => {
  // globset 0.4, checked in a scratch crate: these match every key, the others only some.
  test.each([
    ['*', true], ['**', true], ['**/*', true], ['**/**', true], ['***', true], ['?*', true], ['**/', true],
    ['*/**', false], ['*/*', false], ['/**', false], ['*.zip', false], ['a/**', false], ['', false],
  ])('matchesAllKeys(%j) is %s', (glob, want) => expect(matchesAllKeys(glob)).toBe(want));

  test.each([
    [['0.0.0.0/0', '::/0'], true],
    [['::/0', '10.0.0.0/8', '0.0.0.0/0'], true],
    [['0.0.0.0/0'], false],
    [['::/0'], false],
    [['10.0.0.0/8', 'fd00::/8'], false],
  ])('matchesEveryAddress(%j) is %s', (list, want) => expect(matchesEveryAddress(list)).toBe(want));
});

// Each change: the rules before and after, the public-access rules, and whether it gives access without
// authentication or refuses requests that were not refused (first match, evaluator.rs; mod.rs puts public-access rules last).
type Row = [string, AdmissionBlock[], AdmissionBlock[], PublicGrant[], boolean, boolean, RegExp | null];
const ROWS: Row[] = [
  ['delete a deny above an allow', [DENY_SECRETS, OPEN], [OPEN], [], true, false, /^Unsigned reads in bucket secrets that match open then get access without authentication; before, deny-secrets refused them$/],
  ['delete a continue above an allow', [CONT_SECRETS, OPEN], [OPEN], [], true, false, /before, auth-secrets sent them to authentication$/],
  ['narrow a deny above an allow to another bucket', [DENY_SECRETS, OPEN], [b('deny-secrets', { bucket: 'other' }, 'deny'), OPEN], [], true, true, /bucket secrets that match open .*deny-secrets refused them/],
  ['re-target a deny to bucket * (an exact name)', [DENY_SECRETS, OPEN], [b('deny-secrets', { bucket: '*' }, 'deny'), OPEN], [], true, true, /bucket secrets/],
  ['narrow a deny above an allow to PUT', [DENY_SECRETS, OPEN], [b('deny-secrets', { bucket: 'secrets', method: ['PUT'] }, 'deny'), OPEN], [], true, false, /secrets that match open/],
  ['narrow a deny to some addresses', [DENY_SECRETS, OPEN], [b('deny-secrets', { bucket: 'secrets', source_ip_list: ['10.0.0.0/8'] }, 'deny'), OPEN], [], true, false, /secrets that match open/],
  ['a deny of GET becomes a deny of HEAD: with a bucket they are one read', [b('d', { bucket: 'secrets', method: ['GET'] }, 'deny'), OPEN], [b('d', { bucket: 'secrets', method: ['HEAD'] }, 'deny'), OPEN], [], false, false, null],
  ['widen a deny to every address (both /0)', [DENY_SECRETS, OPEN], [b('deny-secrets', { bucket: 'secrets', source_ip_list: ['0.0.0.0/0', '::/0'] }, 'deny'), OPEN], [], false, false, null],
  ['add an allow above a deny', [DENY_SECRETS], [b('peek', { bucket: 'secrets' }, 'allow-anonymous'), DENY_SECRETS], [], true, false, /^Unsigned reads in bucket secrets that match peek .*before, deny-secrets refused them$/],
  ['add an allow below a deny of its bucket', [DENY_SECRETS], [DENY_SECRETS, b('peek', { bucket: 'secrets' }, 'allow-anonymous')], [], false, false, null],
  ['add an allow to an empty list', [], [REL], [], true, false, /^Unsigned reads in bucket releases that match pub-rel .*before, they needed authentication$/],
  ['add a signed-only allow', [], [b('sig', { bucket: 'x', authenticated: true }, 'allow-anonymous')], [], true, true, /^Signed reads in bucket x that match sig then get access without authentication \(the proxy does not check their signature\)/],
  ['add an allow for writes only', [], [b('w', { method: ['PUT'] }, 'allow-anonymous')], [], false, false, null],
  ['add a deny', [], [DENY_SECRETS], [], false, true, /^Requests in bucket secrets that match deny-secrets then get refused; before, they needed authentication$/],
  ['add a continue above a public-access rule', [], [b('c', { bucket: 'site' }, 'continue')], PUB, false, false, null],
  ['delete a continue above a public-access rule', [b('c', { bucket: 'site' }, 'continue')], [], PUB, true, false, /match public-prefix:site .*before, c sent them to authentication$/],
  ['delete an allow when a later allow still admits', [REL, OPEN], [OPEN], [], false, false, null],
  ['move an allow above a deny', [DENY_SECRETS, OPEN], [OPEN, DENY_SECRETS], [], true, false, /deny-secrets refused them/],
  ['move a deny above an allow', [OPEN, DENY_SECRETS], [DENY_SECRETS, OPEN], [], false, true, /then get refused; before, they had access through open, or they needed authentication$/],
  ['bucket case: the server lowercases it', [b('d', { bucket: 'Data' }, 'deny'), OPEN], [OPEN, b('d', { bucket: 'Data' }, 'deny')], [], true, false, /bucket data/],
  ['swap two allows of other buckets', [REL, b('x', { bucket: 'x' }, 'allow-anonymous')], [b('x', { bucket: 'x' }, 'allow-anonymous'), REL], [], false, false, null],
];

describe('what a change makes readable without credentials, or newly refused', () => {
  test.each(ROWS)('%s: public %#', (_name, before, after, pub, pubWant, refusedWant, text) => {
    const lines = exposureLines(compare(before, after, pub));
    expect(lines.some((l) => /get access without authentication/.test(l))).toBe(pubWant);
    expect(lines.some((l) => /then get refused/.test(l))).toBe(refusedWant);
    if (text) expect(lines.some((l) => text.test(l))).toBe(true);
  });
});

describe('the reviewer probe', () => {
  test('delete an allow while another allow still admits: names it, says nothing about refusal', () => {
    const t = deleteText([REL, OPEN], REL, []);
    expect(t).toBe('Unsigned reads that match it then get access without authentication through open. The change applies to the next request');
    expect(t).not.toMatch(/refuse/);
  });
  test('delete a deny or a continue that shields an allow: says what becomes readable', () => {
    expect(deleteText([DENY_SECRETS, OPEN], DENY_SECRETS, [])).toMatch(/Unsigned reads in bucket secrets that match open then get access without authentication; before, deny-secrets refused them/);
    expect(deleteText([CONT_SECRETS, OPEN], CONT_SECRETS, [])).toMatch(/before, auth-secrets sent them to authentication/);
  });
  test('an edit that narrows a deny above an allow warns; one that changes nothing stays quiet', () => {
    const narrowed = b('deny-secrets', { bucket: 'secrets', method: ['PUT'] }, 'deny');
    expect(ruleChangeText([DENY_SECRETS, OPEN], DENY_SECRETS, narrowed, [])).toMatch(/before, deny-secrets refused them/);
    expect(ruleChangeText([DENY_SECRETS, OPEN], DENY_SECRETS, DENY_SECRETS, [])).toBeNull();
  });
  test('adding an allow names the deny it bypasses', () => {
    // A new rule goes last, so it reaches only what no rule above decides; the move then says what it bypasses.
    const peek = b('peek', { bucket: 'secrets' }, 'allow-anonymous');
    expect(ruleChangeText([DENY_SECRETS], null, peek, [])).toBeNull();
    expect(moveText([DENY_SECRETS, peek], peek, DENY_SECRETS, 'up', [])).toMatch(/Unsigned reads in bucket secrets that match peek .*before, deny-secrets refused them/);
  });
  test('bucket case: Data and data are one bucket', () => {
    expect(moveText([b('a', { bucket: 'Data' }, 'deny'), b('b', { bucket: 'data' }, 'allow-anonymous')], b('b', { bucket: 'data' }, 'allow-anonymous'), b('a', { bucket: 'Data' }, 'deny'), 'up', [])).toMatch(/bucket data .*before, a refused them/);
  });
});
