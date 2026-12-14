// What a change of the request rules does: the first-match answer of each request class before and after. Pure.
// Server: src/admission/evaluator.rs (first match, predicates), auth.rs (anonymous user, open access), mod.rs (public-access rules last).
import type { AdmissionBlock } from '../adminApi';

const METHODS = ['GET', 'HEAD', 'PUT', 'POST', 'DELETE', 'PATCH', 'OPTIONS'] as const;
const READS = new Set(['GET', 'HEAD']);
/** A bucket that no rule names: a value no bucket name can be. */
const OTHER = '\u0000';
/** The bucket of a request that names none (ListBuckets): evaluator.rs bucket_matches compares it with `bucket: ""`. */
const NO_BUCKET = '';
/** Most unknown conditions (key patterns, address lists, public prefixes) one class may carry: 2^n cases. */
const MAX_ATOMS = 8;
const MAX_BUCKETS = 40;

/** A condition is present when the rule sets it, even to an empty value: the server tests `is_some()`. */
export const has = <T,>(x: T | undefined): x is T => x !== undefined;

/**
 * A key pattern that matches every key and the empty text, so it also covers a root listing
 * (evaluator.rs matches_all_below("")). globset lets `*` cross `/` and makes `**`/ optional.
 */
export function matchesAllKeys(glob: string): boolean {
  const parts = glob.split('/');
  const last = parts[parts.length - 1];
  return parts.slice(0, -1).every((p) => p === '**') && /^\*+$/.test(last);
}

/** Every client: a /0 network of IPv4 and one of IPv6 (an IPv4-mapped address counts as IPv4, rate_limiter.rs normalize_ip). */
export function matchesEveryAddress(list: string[]): boolean {
  const zero = list.filter((e) => /\/0$/.test(e.trim()));
  return zero.some((e) => !e.includes(':')) && zero.some((e) => e.includes(':'));
}

type Signed = 'any' | 'signed' | 'unsigned';
function signedOf(b: AdmissionBlock): Signed {
  const a = b.match.authenticated;
  if (a === true) return 'signed';
  if (a === false || b.action === 'allow-anonymous') return 'unsigned';
  return 'any';
}

/** A public-access rule: unsigned reads of one bucket's public prefixes. */
export interface PublicGrant {
  name: string;
  bucket: string;
}

type Rule = { name: string; never?: boolean; bucket?: string; methods?: string[]; oneRead?: boolean; signed: Signed; ips?: string; glob?: string; action: AdmissionBlock['action'] | 'public' };

function ruleOf(b: AdmissionBlock): Rule {
  const m = b.match;
  const ips = has(m.source_ip_list) && !matchesEveryAddress(m.source_ip_list) ? `ip:${[...m.source_ip_list].sort().join(',')}` : undefined;
  const glob = has(m.path_glob) && !matchesAllKeys(m.path_glob) ? m.path_glob : undefined;
  return {
    name: b.name,
    // evaluator.rs:234-245: an empty address list matches no request.
    never: m.source_ip_list?.length === 0,
    bucket: m.bucket?.toLowerCase(),
    methods: m.method?.map((x) => x.toUpperCase()),
    // evaluator.rs request_facts_match: with a bucket or a key pattern (is_some), GET and HEAD are one read.
    oneRead: has(m.bucket) || has(m.path_glob),
    signed: signedOf(b),
    ips,
    glob,
    action: b.action,
  };
}

/** A request class: signed or not, its bucket, its method, and whether it names a key (a request with none: a listing or a bucket verb). */
interface Class {
  signed: boolean;
  bucket: string;
  method: string;
  keyless: boolean;
}

/** What a request gets: refused by a rule, read access without credentials, authentication, or (open access) everything without credentials. */
type Outcome = { kind: 'refused' | 'public' | 'auth' | 'open'; rule: string | null };

/** The yes/no condition a key pattern or a public prefix sets for a class (evaluator.rs:176-192 for a request with no key). */
function globAtom(r: Rule, c: Class): string {
  if (!c.keyless) return `key:${r.glob}`;
  return r.action === 'allow-anonymous' ? `some-below:${r.glob}` : `all-below:${r.glob}`;
}

function matches(r: Rule, c: Class, atoms: Map<string, boolean>): boolean {
  if (r.action === 'public') return !c.signed && READS.has(c.method) && r.bucket === c.bucket && atoms.get(`pp:${c.bucket}`) === true;
  if (r.never) return false;
  if (r.signed !== 'any' && (r.signed === 'signed') !== c.signed) return false;
  if (has(r.bucket) && r.bucket !== c.bucket) return false;
  if (r.methods) {
    const named = (x: string) => r.methods!.includes(x);
    if (!named(c.method) && !(r.oneRead && READS.has(c.method) && (named('GET') || named('HEAD')))) return false;
  }
  if (r.ips && atoms.get(r.ips) !== true) return false;
  if (has(r.glob) && atoms.get(globAtom(r, c)) !== true) return false;
  return true;
}

function outcome(rules: Rule[], c: Class, atoms: Map<string, boolean>, open: boolean): Outcome {
  for (const r of rules) {
    if (!matches(r, c, atoms)) continue;
    const a = r.action;
    if (a === 'deny' || typeof a === 'object') return { kind: 'refused', rule: r.name };
    // auth.rs:1036-1050: open access serves every request that no deny or reject stops, before the anonymous branch.
    if (open) return { kind: 'open', rule: null };
    if (a === 'continue') return { kind: 'auth', rule: r.name };
    // auth.rs build_anonymous_user: reads of a bucket only. A signed request loses its own user; an unsigned one fares as in authentication.
    if (READS.has(c.method) && c.bucket !== NO_BUCKET) return { kind: 'public', rule: r.name };
    return c.signed ? { kind: 'refused', rule: r.name } : { kind: 'auth', rule: null };
  }
  return open ? { kind: 'open', rule: null } : { kind: 'auth', rule: null };
}

/** One request class whose answer the change moves, with the yes/no conditions of the case. */
interface Shift extends Class {
  when: string[];
  before: Outcome;
  after: Outcome;
}

export type Comparison = { shifts: Shift[]; uncertain: false } | { shifts: []; uncertain: true };

function rulesOf(list: AdmissionBlock[], pub: PublicGrant[]): Rule[] {
  return [...list.map(ruleOf), ...pub.map((p) => ({ name: p.name, bucket: p.bucket.toLowerCase(), signed: 'unsigned' as const, action: 'public' as const }))];
}

/**
 * Every request class the rules tell apart (signed or not, each named bucket and one other, each method, with a key or
 * without, and each yes/no of the key patterns, address lists and public prefixes that can concern it), before and after.
 * The yes/no cases are taken as independent: a combination no request has can add a shift, never hide one.
 * `open`: the proxy has open access (whoami mode "open", auth.rs whoami_mode).
 */
export function compare(before: AdmissionBlock[], after: AdmissionBlock[], pub: PublicGrant[], open = false): Comparison {
  const a = rulesOf(before, pub);
  const b = rulesOf(after, pub);
  const buckets = [...new Set([...a, ...b].flatMap((r) => (has(r.bucket) ? [r.bucket] : [])))];
  if (buckets.length > MAX_BUCKETS) return { shifts: [], uncertain: true };
  const shifts: Shift[] = [];
  for (const bucket of [...buckets, OTHER]) {
    const near = [...a, ...b].filter((r) => !has(r.bucket) || r.bucket === bucket);
    // A request with no bucket (ListBuckets) names no key either.
    for (const keyless of bucket === NO_BUCKET ? [true] : [false, true]) {
      const probe = { signed: false, bucket, method: 'GET', keyless };
      const names = [...new Set(near.flatMap((r) => [r.ips, has(r.glob) && r.action !== 'public' ? globAtom(r, probe) : undefined, r.action === 'public' ? `pp:${bucket}` : undefined]).filter(has))];
      if (names.length > MAX_ATOMS) return { shifts: [], uncertain: true };
      for (let mask = 0; mask < 1 << names.length; mask++) {
        const atoms = new Map(names.map((n, i) => [n, (mask & (1 << i)) !== 0]));
        const when = names.filter((n) => atoms.get(n));
        for (const signed of [false, true]) {
          for (const method of METHODS) {
            const c = { signed, bucket, method, keyless };
            const x = outcome(a, c, atoms, open);
            const y = outcome(b, c, atoms, open);
            if (x.kind !== y.kind || x.rule !== y.rule) shifts.push({ ...c, when, before: x, after: y });
          }
        }
      }
    }
  }
  return { shifts, uncertain: false };
}

/** The effect itself, for comparing two effects: every class that moves, with its conditions and both answers. */
export function effectKey(cmp: Comparison): string {
  // In a fixed order: the order of the rules must not make two equal effects differ.
  return cmp.uncertain ? 'uncertain' : cmp.shifts.map((s) => JSON.stringify([s.signed, s.bucket, s.method, s.keyless, [...s.when].sort(), s.before, s.after])).sort().join('\n');
}

function bucketsText(buckets: string[]): string {
  const named = buckets.filter((b) => b !== OTHER && b !== NO_BUCKET).sort();
  const parts = [
    buckets.includes(NO_BUCKET) ? 'the bucket list' : '',
    named.length === 1 ? `bucket ${named[0]}` : named.length > 1 ? `buckets ${named.join(', ')}` : '',
    buckets.includes(OTHER) ? (named.length > 0 ? 'any bucket that no rule names' : 'every bucket that no rule names') : '',
  ];
  return parts.filter(Boolean).join(' and ');
}

function beforeText(o: Outcome): string {
  if (o.kind === 'refused') return `${o.rule} refused them`;
  if (o.kind === 'public') return `they had access through ${o.rule}`;
  if (o.kind === 'open') return 'they had full access without credentials';
  return o.rule ? `${o.rule} sent them to authentication` : 'they needed authentication';
}

export const UNCERTAIN = 'The page cannot work out this change for so many rules and conditions: it may give access without authentication, or refuse requests';

/**
 * The sentences of what becomes readable without credentials, and what becomes refused; empty: neither.
 * A signed read that an allow rule admits counts: the proxy does not check its signature (auth.rs, the anonymous branch).
 */
export function exposureLines(cmp: Comparison): string[] {
  if (cmp.uncertain) return [UNCERTAIN];
  const groups = new Map<string, { buckets: Set<string>; was: Set<string>; what: Set<string> }>();
  const add = (key: string, s: Shift) => {
    const g = groups.get(key) ?? { buckets: new Set(), was: new Set(), what: new Set() };
    groups.set(key, g);
    g.buckets.add(s.bucket);
    g.was.add(beforeText(s.before));
    g.what.add(s.keyless ? 'listings' : 'reads');
  };
  for (const s of cmp.shifts) {
    const a = s.after;
    if (a.kind === 'public' && s.before.kind !== 'public') add(`public|${s.signed ? 'Signed' : 'Unsigned'}|${a.rule}`, s);
    else if (a.kind === 'open' && s.before.kind === 'refused') add(`open||${s.before.rule}`, s);
    else if (a.kind === 'refused' && s.before.kind !== 'refused' && a.rule) add(`refused||${a.rule}`, s);
  }
  return [...groups].map(([key, g]) => {
    const [kind, who, rule] = key.split('|');
    const where = bucketsText([...g.buckets]);
    const was = [...g.was].join(', or ');
    const what = ['reads', 'listings'].filter((w) => g.what.has(w)).join(' and ');
    if (kind === 'open') return `With open access, requests in ${where} that ${rule} refused then get full access without credentials: read, write and delete`;
    return kind === 'public'
      ? `${who} ${what} in ${where} that match ${rule} then get access without authentication${who === 'Signed' ? ' (the proxy does not check their signature)' : ''}; before, ${was}`
      : `Requests in ${where} that match ${rule} then get refused; before, ${was}`;
  });
}

/** Where the requests that `held` decided go once it is deleted: named, never assumed. Empty when uncertain. */
export function fateLines(cmp: Comparison, held: AdmissionBlock): string[] {
  if (cmp.uncertain) return [];
  const allow = held.action === 'allow-anonymous';
  const out = new Map<string, number>();
  for (const s of cmp.shifts) {
    if (s.before.rule !== held.name || (allow && !READS.has(s.method))) continue;
    const a = s.after;
    if (a.kind === 'public') out.set(`get access without authentication through ${a.rule}`, 0);
    else if (a.kind === 'open') out.set('get full access without credentials, because the proxy has open access', 0);
    else if (a.kind === 'refused') out.set(`are refused by ${a.rule}`, 1);
    else out.set(`${a.rule ? `go to authentication through ${a.rule}` : 'go to authentication'}${allow && !s.signed ? ', which refuses an unsigned request unless the proxy has open access' : ''}`, 2);
  }
  // Access first, then refusals, then authentication.
  return [...out].sort((x, y) => x[1] - y[1]).map(([t]) => t);
}
