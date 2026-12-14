import { describe, expect, test } from 'vitest';
import type { AdmissionBlock } from '../adminApi';
import { compare, exposureLines, matchesAllKeys, matchesEveryAddress, type PublicGrant } from '../next/admissionEffect';
import { catchAllText, deleteText, isCatchAll, moveText, ruleChangeText, ruleRow } from '../next/admissionView';

const b = (name: string, match: AdmissionBlock['match'], action: AdmissionBlock['action']): AdmissionBlock => ({ name, match, action });
const DENY_SECRETS = b('deny-secrets', { bucket: 'secrets' }, 'deny');
const CONT_SECRETS = b('auth-secrets', { bucket: 'secrets' }, 'continue');
const OPEN = b('open', { path_glob: '**' }, 'allow-anonymous');
const REL = b('pub-rel', { bucket: 'releases' }, 'allow-anonymous');
const PUB: PublicGrant[] = [{ name: 'public-prefix:site', bucket: 'site' }];

describe('conditions that cover all', () => {
  // globset 0.4, checked in a scratch crate: these match every key, the others only some.
  test.each([
    ['*', true], ['**', true], ['**/*', true], ['**/**', true], ['***', true],
    // These match every key but not "": a root listing is not covered (evaluator.rs matches_all_below("")).
    ['?*', false], ['*?', false], ['**/*?', false], ['?**', false], ['**/', false],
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
  ['delete a deny above an allow', [DENY_SECRETS, OPEN], [OPEN], [], true, false, /^Unsigned reads and listings in bucket secrets that match open then get access without authentication; before, deny-secrets refused them$/],
  ['delete a continue above an allow', [CONT_SECRETS, OPEN], [OPEN], [], true, false, /before, auth-secrets sent them to authentication$/],
  ['narrow a deny above an allow to another bucket', [DENY_SECRETS, OPEN], [b('deny-secrets', { bucket: 'other' }, 'deny'), OPEN], [], true, true, /bucket secrets that match open .*deny-secrets refused them/],
  ['re-target a deny to bucket * (an exact name)', [DENY_SECRETS, OPEN], [b('deny-secrets', { bucket: '*' }, 'deny'), OPEN], [], true, true, /bucket secrets/],
  ['narrow a deny above an allow to PUT', [DENY_SECRETS, OPEN], [b('deny-secrets', { bucket: 'secrets', method: ['PUT'] }, 'deny'), OPEN], [], true, false, /secrets that match open/],
  ['narrow a deny to some addresses', [DENY_SECRETS, OPEN], [b('deny-secrets', { bucket: 'secrets', source_ip_list: ['10.0.0.0/8'] }, 'deny'), OPEN], [], true, false, /secrets that match open/],
  ['a deny of GET becomes a deny of HEAD: with a bucket they are one read', [b('d', { bucket: 'secrets', method: ['GET'] }, 'deny'), OPEN], [b('d', { bucket: 'secrets', method: ['HEAD'] }, 'deny'), OPEN], [], false, false, null],
  // A present but empty condition matches (almost) nothing on the server: evaluator.rs:200-201, :234-245; spec.rs accepts them.
  ...([{ bucket: '' }, { source_ip_list: [] }, { path_glob: '' }] as AdmissionBlock['match'][]).map((m): Row => [
    `delete a deny of everything under a deny of ${JSON.stringify(m)}`,
    [b('d', m, 'deny'), b('e', {}, 'deny'), b('x', {}, 'allow-anonymous')],
    [b('d', m, 'deny'), b('x', {}, 'allow-anonymous')],
    [], true, false, /match x then get access without authentication; before, e refused them/,
  ]),
  ['delete a deny under a continue of key pattern ?* (no root listing)', [b('c', { bucket: 'b', path_glob: '?*' }, 'continue'), b('e', { bucket: 'b' }, 'deny')], [b('c', { bucket: 'b', path_glob: '?*' }, 'continue')], [{ name: 'public-prefix:b', bucket: 'b' }], true, false, /listings in bucket b that match public-prefix:b then get access without authentication; before, e refused them$/],
  ['widen a deny to every address (both /0)', [DENY_SECRETS, OPEN], [b('deny-secrets', { bucket: 'secrets', source_ip_list: ['0.0.0.0/0', '::/0'] }, 'deny'), OPEN], [], false, false, null],
  ['add an allow above a deny', [DENY_SECRETS], [b('peek', { bucket: 'secrets' }, 'allow-anonymous'), DENY_SECRETS], [], true, false, /^Unsigned reads and listings in bucket secrets that match peek .*before, deny-secrets refused them$/],
  ['add an allow below a deny of its bucket', [DENY_SECRETS], [DENY_SECRETS, b('peek', { bucket: 'secrets' }, 'allow-anonymous')], [], false, false, null],
  ['add an allow to an empty list', [], [REL], [], true, false, /^Unsigned reads and listings in bucket releases that match pub-rel .*before, they needed authentication$/],
  ['add a signed-only allow', [], [b('sig', { bucket: 'x', authenticated: true }, 'allow-anonymous')], [], true, true, /^Signed reads and listings in bucket x that match sig then get access without authentication \(the proxy does not check their signature\)/],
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
    expect(deleteText([DENY_SECRETS, OPEN], DENY_SECRETS, [])).toMatch(/Unsigned reads and listings in bucket secrets that match open then get access without authentication; before, deny-secrets refused them/);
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
    expect(moveText([DENY_SECRETS, peek], peek, DENY_SECRETS, 'up', [])).toMatch(/Unsigned reads and listings in bucket secrets that match peek .*before, deny-secrets refused them/);
  });
  test('bucket case: Data and data are one bucket', () => {
    expect(moveText([b('a', { bucket: 'Data' }, 'deny'), b('b', { bucket: 'data' }, 'allow-anonymous')], b('b', { bucket: 'data' }, 'allow-anonymous'), b('a', { bucket: 'Data' }, 'deny'), 'up', [])).toMatch(/bucket data .*before, a refused them/);
  });
});

describe('rules the form cannot make but the API accepts', () => {
  test('an empty bucket, address list or key pattern is a condition, not "every request"', () => {
    expect(isCatchAll(b('d', { bucket: '' }, 'deny'))).toBe(false);
    expect(isCatchAll(b('d', { source_ip_list: [] }, 'deny'))).toBe(false);
    expect(isCatchAll(b('d', { path_glob: '' }, 'deny'))).toBe(false);
    expect(ruleRow(b('d', { bucket: '' }, 'deny')).subtitle).toBe('Deny (403) · only the bucket list');
    expect(ruleRow(b('d', { source_ip_list: [] }, 'deny')).subtitle).toBe('Deny (403) · matches no request');
    expect(ruleRow(b('d', { path_glob: '' }, 'deny')).subtitle).toBe('Deny (403) · no object key');
  });
  test('a deny of ?* is not "every request": the root listing escapes it', () => {
    expect(catchAllText(b('d', { path_glob: '?*' }, 'deny'), [], 0)).toBeNull();
  });
});

describe('too many conditions to work out', () => {
  test('the delete text says so once, as one sentence', () => {
    const many = Array.from({ length: 9 }, (_, i) => b(`d${i}`, { source_ip_list: [`10.0.${i}.0/24`] }, 'deny'));
    const t = deleteText([...many, OPEN], many[0], []);
    expect(t).toBe('The page cannot work out this change for so many rules and conditions: it may give access without authentication, or refuse requests. The change applies to the next request');
  });
});

// The reviewer's differential probe, kept: random changes, a reference evaluator written from evaluator.rs over concrete
// requests, and the rule that the model never misses a request that gets access or a refusal it did not have.
describe('the model against a reference evaluator', () => {
  type Block = AdmissionBlock;
  type Pub = { name: string; bucket: string; prefixes: string[] };
  // globset (literal_separator off) as regexes, from globset 0.4 glob.rs.
  const GLOBS: Record<string, RegExp> = {
    '*': /^.*$/s, '**': /^.*$/s, '?*': /^..*$/s, '*?': /^.*.$/s, '?**': /^..*$/s, '**/*?': /^(?:\/?|.*\/).*.$/s, 'a/*': /^a\/.*$/s, 'a/**': /^a\/.*$/s,
    '**/a': /^(?:\/?|.*\/)a$/s, '*a': /^.*a$/s, 'a*': /^a.*$/s, a: /^a$/s, '**/*': /^(?:\/?|.*\/).*$/s, '?': /^.$/s, 'b/**': /^b\/.*$/s, '': /^$/s,
  };
  const UNIVERSE: string[] = [''];
  (function gen(s: string, n: number) {
    if (n === 0) return;
    for (const c of ['a', 'b', 'x', '/']) {
      UNIVERSE.push(s + c);
      gen(s + c, n - 1);
    }
  })('', 4);
  const memo = new Map<string, boolean>();
  const below = (g: string, p: string, all: boolean) => {
    const k = `${all}|${g}|${p}`;
    if (!memo.has(k)) memo.set(k, all ? UNIVERSE.every((s) => GLOBS[g].test(p + s)) : UNIVERSE.some((s) => GLOBS[g].test(p + s)));
    return memo.get(k)!;
  };
  const v4 = (ip: string) => ip.split('.').reduce((a, x) => a * 256 + Number(x), 0);
  function contains(net: string, ip: string): boolean {
    const [addr, lenS] = net.split('/');
    const len = Number(lenS);
    if (addr.includes(':') !== ip.includes(':')) return false;
    if (ip.includes(':')) return len === 0;
    if (len === 0) return true;
    const m = 2 ** 32 - 2 ** (32 - len);
    return ((v4(addr) & m) >>> 0) === ((v4(ip) & m) >>> 0);
  }
  type Req = { method: string; bucket: string; key: string | null; prefix: string | null; signed: boolean; ip: string };
  type Dec = { kind: 'allow' | 'deny' | 'continue'; rule: string | null };
  const isRead = (m: string) => m === 'GET' || m === 'HEAD';
  function matchesPred(blk: Block, r: Req): boolean {
    const p = blk.match;
    if (p.method) {
      const named = (n: string) => p.method!.some((m) => m.toUpperCase() === n);
      const oneRead = p.bucket !== undefined || p.path_glob !== undefined;
      if (!(named(r.method) || (oneRead && isRead(r.method) && (named('GET') || named('HEAD'))))) return false;
    }
    if (p.source_ip_list && !p.source_ip_list.some((n) => contains(n, r.ip))) return false;
    if (p.authenticated !== undefined) {
      if (p.authenticated !== r.signed) return false;
    } else if (blk.action === 'allow-anonymous' && r.signed) return false;
    if (p.bucket !== undefined && p.bucket.toLowerCase() !== r.bucket) return false;
    if (p.path_glob !== undefined) {
      if (r.key !== null) return GLOBS[p.path_glob].test(r.key);
      return below(p.path_glob, r.prefix ?? '', blk.action !== 'allow-anonymous');
    }
    return true;
  }
  function evalServer(list: Block[], pub: Pub[], r: Req): Dec {
    for (const blk of list) {
      if (!matchesPred(blk, r)) continue;
      const a = blk.action;
      return { kind: a === 'allow-anonymous' ? 'allow' : a === 'continue' ? 'continue' : 'deny', rule: blk.name };
    }
    for (const p of [...pub].sort((x, y) => (x.name < y.name ? -1 : 1))) {
      if (!isRead(r.method) || r.signed || r.bucket !== p.bucket) continue;
      const pre = r.prefix ?? '';
      const hit = r.key !== null ? p.prefixes.some((pp) => r.key!.startsWith(pp)) : p.prefixes.some((pp) => pre.startsWith(pp) || pp.startsWith(pre));
      if (hit) return { kind: 'allow', rule: p.name };
    }
    return { kind: 'continue', rule: null };
  }

  test.each([1, 7, 42])('seed %i: no change gives access or a refusal the model misses', (start) => {
    let seed = start;
    const rnd = () => {
      seed = (seed * 1103515245 + 12345) & 0x7fffffff;
      return seed / 0x7fffffff;
    };
    const pick = <T,>(xs: readonly T[]): T => xs[Math.floor(rnd() * xs.length)];
    const IPLISTS = [['10.0.0.0/8'], ['0.0.0.0/0', '::/0'], ['192.168.0.0/16', '10.0.0.0/8'], ['0.0.0.0/0'], ['10.0.0.0/8', '::/0'], []];
    const METHODSETS = [['GET'], ['HEAD'], ['PUT'], ['GET', 'PUT'], ['DELETE', 'POST']];
    const ACTIONS: Block['action'][] = ['deny', 'allow-anonymous', 'continue', { type: 'reject', status: 503 }];
    let n = 0;
    const randBlock = (): Block => {
      const match: Block['match'] = {};
      if (rnd() < 0.5) match.bucket = pick(['b', 'c', 'B', '']);
      if (rnd() < 0.4) match.path_glob = pick(Object.keys(GLOBS));
      if (rnd() < 0.3) match.method = pick(METHODSETS);
      if (rnd() < 0.25) match.source_ip_list = pick(IPLISTS);
      if (rnd() < 0.3) match.authenticated = rnd() < 0.5;
      return { name: `r${n++}`, match, action: pick(ACTIONS) };
    };
    const REQS: Req[] = [];
    for (const method of ['GET', 'HEAD', 'PUT', 'POST', 'DELETE', 'PATCH', 'OPTIONS'])
      for (const signed of [false, true])
        for (const ip of ['10.0.0.1', '192.168.1.1', '8.8.8.8', '::1']) {
          // ListBuckets: no bucket, no key.
          REQS.push({ method, bucket: '', key: null, prefix: null, signed, ip });
          for (const bucket of ['b', 'c', 'zz'])
            for (const [key, prefix] of [[null, null], [null, 'a'], [null, 'a/'], [null, 'b'], ['a', null], ['a/x', null], ['b', null], ['x', null], ['/a', null], ['ba', null], ['b/a', null]] as Array<[string | null, string | null]>)
              REQS.push({ method, bucket, key, prefix, signed, ip });
        }
    const misses: string[] = [];
    let checked = 0;
    for (let t = 0; t < 1200 && misses.length === 0; t++) {
      n = 0;
      const before = Array.from({ length: 1 + Math.floor(rnd() * 4) }, randBlock);
      const pub: Pub[] = [];
      if (rnd() < 0.5) pub.push({ name: 'public-prefix:b', bucket: 'b', prefixes: [pick(['a/', '', 'b'])] });
      if (rnd() < 0.3) pub.push({ name: 'public-prefix:c', bucket: 'c', prefixes: [pick(['a/', ''])] });
      const open = rnd() < 0.2;
      const kind = pick(['add', 'edit', 'delete', 'move'] as const);
      const i = Math.floor(rnd() * before.length);
      let after: Block[];
      if (kind === 'add') after = [...before, randBlock()];
      else if (kind === 'edit') {
        after = [...before];
        after[i] = { ...randBlock(), name: before[i].name };
      } else if (kind === 'delete') after = before.filter((_, j) => j !== i);
      else {
        if (before.length < 2) continue;
        after = [...before];
        const j = i === 0 ? 1 : i - 1;
        [after[i], after[j]] = [after[j], after[i]];
      }
      const cmp = compare(before, after, pub, open);
      if (cmp.uncertain) continue;
      checked++;
      const named = new Set([...before, ...after].flatMap((x) => (x.match.bucket === undefined ? [] : [x.match.bucket.toLowerCase()])).concat(pub.map((p) => p.bucket)));
      const shifted = (r: Req, test: (s: (typeof cmp.shifts)[number]) => boolean) =>
        cmp.shifts.some((s) => s.signed === r.signed && s.method === r.method && s.keyless === (r.key === null) && (named.has(r.bucket) ? s.bucket === r.bucket : !named.has(s.bucket) && s.bucket !== '') && test(s));
      for (const r of REQS) {
        if (r.bucket === '' && !named.has('')) continue;
        const x = evalServer(before, pub, r);
        const y = evalServer(after, pub, r);
        let miss = false;
        if (open) {
          // auth.rs:1036-1050: open access serves what no deny or reject stops.
          if (y.kind !== 'deny' && x.kind === 'deny') miss = !shifted(r, (s) => s.after.kind === 'open' && s.before.kind === 'refused' && s.before.rule === x.rule);
          else if (y.kind === 'deny' && x.kind !== 'deny') miss = !shifted(r, (s) => s.after.kind === 'refused' && s.after.rule === y.rule);
        } else if (y.kind === 'allow' && isRead(r.method) && r.bucket !== '' && !(x.kind === 'allow' && x.rule !== null)) {
          miss = !shifted(r, (s) => s.after.kind === 'public' && s.after.rule === y.rule && s.before.kind !== 'public');
        } else if (y.kind === 'deny' && x.kind !== 'deny') {
          miss = !shifted(r, (s) => s.after.kind === 'refused' && s.after.rule === y.rule && s.before.kind !== 'refused');
        }
        if (miss) {
          misses.push(`${kind} open=${open} ${JSON.stringify({ before, after, pub })} req ${JSON.stringify(r)} ${JSON.stringify(x)} -> ${JSON.stringify(y)}`);
          break;
        }
      }
    }
    expect(misses).toEqual([]);
    expect(checked).toBeGreaterThan(600);
  }, 120_000);
});
