// What a change of the request rules does: the first-match answer of each request class before and after. Pure.
// Server: src/admission/evaluator.rs (first match, predicates), grant.rs (reads only), mod.rs (public-access rules last).
import type { AdmissionBlock } from '../adminApi';

const METHODS = ['GET', 'HEAD', 'PUT', 'POST', 'DELETE', 'PATCH', 'OPTIONS'] as const;
const READS = new Set(['GET', 'HEAD']);
/** A bucket that no rule names. */
const OTHER = '';
/** Most unknown conditions (key patterns, address lists, public prefixes) one class may carry: 2^n cases. */
const MAX_ATOMS = 8;
const MAX_BUCKETS = 40;

/**
 * A key pattern that matches every key. globset (no literal separator) lets `*` cross `/`, and `**`/ is optional:
 * checked with globset 0.4 on `*`, `**`, `**\/*`, `**\/**`, `**\/`, `?*` (all match) and `*\/**`, `*\/*`, `\/**` (do not).
 */
export function matchesAllKeys(glob: string): boolean {
  const parts = glob.split('/');
  const last = parts[parts.length - 1];
  const head = parts.slice(0, -1);
  if (!head.every((p) => p === '**')) return false;
  return /^\*+$/.test(last) || /^\*+\?\*?$|^\*?\?\*+$/.test(last) || (last === '' && head.length > 0);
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

type Rule = { name: string; bucket?: string; methods?: string[]; oneRead?: boolean; signed: Signed; ips?: string; glob?: string; action: AdmissionBlock['action'] | 'public' };

function ruleOf(b: AdmissionBlock): Rule {
  const m = b.match;
  const ips = m.source_ip_list?.length && !matchesEveryAddress(m.source_ip_list) ? `ip:${[...m.source_ip_list].sort().join(',')}` : undefined;
  const glob = m.path_glob && !matchesAllKeys(m.path_glob) ? `glob:${m.path_glob}` : undefined;
  // evaluator.rs request_facts_match: with a bucket or a key pattern, GET and HEAD are one read.
  return { name: b.name, bucket: m.bucket?.toLowerCase(), methods: m.method?.map((x) => x.toUpperCase()), oneRead: Boolean(m.bucket || m.path_glob), signed: signedOf(b), ips, glob, action: b.action };
}

interface Class {
  signed: boolean;
  bucket: string;
  method: string;
}

/** What a request gets: refused by a rule, read access without credentials, or authentication. */
type Outcome = { kind: 'refused' | 'public' | 'auth'; rule: string | null };

function matches(r: Rule, c: Class, atoms: Map<string, boolean>): boolean {
  if (r.action === 'public') return !c.signed && READS.has(c.method) && r.bucket === c.bucket && atoms.get(`pp:${c.bucket}`) === true;
  if (r.signed !== 'any' && (r.signed === 'signed') !== c.signed) return false;
  if (r.bucket !== undefined && r.bucket !== c.bucket) return false;
  if (r.methods) {
    const named = (x: string) => r.methods!.includes(x);
    if (!named(c.method) && !(r.oneRead && READS.has(c.method) && (named('GET') || named('HEAD')))) return false;
  }
  if (r.ips && atoms.get(r.ips) !== true) return false;
  if (r.glob && atoms.get(r.glob) !== true) return false;
  return true;
}

function outcome(rules: Rule[], c: Class, atoms: Map<string, boolean>): Outcome {
  for (const r of rules) {
    if (!matches(r, c, atoms)) continue;
    const a = r.action;
    if (a === 'public') return { kind: 'public', rule: r.name };
    // auth.rs build_anonymous_user: reads only. A signed writer loses its own user; an unsigned one fares as in authentication (auth.rs:1036, open access).
    if (a === 'allow-anonymous') return READS.has(c.method) ? { kind: 'public', rule: r.name } : c.signed ? { kind: 'refused', rule: r.name } : { kind: 'auth', rule: null };
    if (a === 'continue') return { kind: 'auth', rule: r.name };
    return { kind: 'refused', rule: r.name };
  }
  return { kind: 'auth', rule: null };
}

/** One request class whose answer the change moves. */
interface Shift {
  signed: boolean;
  bucket: string;
  method: string;
  before: Outcome;
  after: Outcome;
}

export type Comparison = { shifts: Shift[]; uncertain: false } | { shifts: []; uncertain: true };

function rulesOf(list: AdmissionBlock[], pub: PublicGrant[]): Rule[] {
  return [...list.map(ruleOf), ...pub.map((p) => ({ name: p.name, bucket: p.bucket.toLowerCase(), signed: 'unsigned' as const, action: 'public' as const }))];
}

/**
 * Every request class the rules tell apart (signed or not, each named bucket and one other, each method, and each
 * yes/no of the key patterns, address lists and public prefixes that can concern it), before and after.
 * The yes/no cases are taken as independent: a combination no request has can add a shift, never hide one.
 */
export function compare(before: AdmissionBlock[], after: AdmissionBlock[], pub: PublicGrant[]): Comparison {
  const a = rulesOf(before, pub);
  const b = rulesOf(after, pub);
  const buckets = [...new Set([...a, ...b].flatMap((r) => (r.bucket === undefined ? [] : [r.bucket])))];
  if (buckets.length > MAX_BUCKETS) return { shifts: [], uncertain: true };
  const shifts: Shift[] = [];
  for (const bucket of [...buckets, OTHER]) {
    const near = [...a, ...b].filter((r) => r.bucket === undefined || r.bucket === bucket);
    const names = [...new Set(near.flatMap((r) => [r.ips, r.glob, r.action === 'public' ? `pp:${bucket}` : undefined]).filter((x): x is string => x !== undefined))];
    if (names.length > MAX_ATOMS) return { shifts: [], uncertain: true };
    for (let mask = 0; mask < 1 << names.length; mask++) {
      const atoms = new Map(names.map((n, i) => [n, (mask & (1 << i)) !== 0]));
      for (const signed of [false, true]) {
        for (const method of METHODS) {
          const c = { signed, bucket, method };
          const x = outcome(a, c, atoms);
          const y = outcome(b, c, atoms);
          if (x.kind !== y.kind || x.rule !== y.rule) shifts.push({ ...c, before: x, after: y });
        }
      }
    }
  }
  return { shifts, uncertain: false };
}

function bucketsText(buckets: string[]): string {
  const named = buckets.filter((b) => b !== OTHER).sort();
  const parts = [named.length === 1 ? `bucket ${named[0]}` : named.length > 1 ? `buckets ${named.join(', ')}` : '', buckets.includes(OTHER) ? (named.length > 0 ? 'any bucket that no rule names' : 'every bucket that no rule names') : ''];
  return parts.filter(Boolean).join(' and ');
}

function beforeText(o: Outcome): string {
  if (o.kind === 'refused') return `${o.rule} refused them`;
  if (o.kind === 'public') return `they had access through ${o.rule}`;
  return o.rule ? `${o.rule} sent them to authentication` : 'they needed authentication';
}

const UNCERTAIN = 'The page cannot work out this change for so many rules and conditions: it may give access without authentication, or refuse requests';

/**
 * The sentences of what becomes readable without credentials, and what becomes refused; empty: neither.
 * A signed read that an allow rule admits counts: the proxy does not check its signature (auth.rs, the anonymous branch).
 */
export function exposureLines(cmp: Comparison): string[] {
  if (cmp.uncertain) return [UNCERTAIN];
  const groups = new Map<string, { buckets: Set<string>; was: Set<string> }>();
  const add = (key: string, s: Shift) => {
    const g = groups.get(key) ?? { buckets: new Set(), was: new Set() };
    groups.set(key, g);
    g.buckets.add(s.bucket);
    g.was.add(beforeText(s.before));
  };
  for (const s of cmp.shifts) {
    if (s.after.kind === 'public' && s.before.kind !== 'public') add(`public|${s.signed ? 'Signed' : 'Unsigned'}|${s.after.rule}`, s);
    else if (s.after.kind === 'refused' && s.before.kind !== 'refused' && s.after.rule) add(`refused||${s.after.rule}`, s);
  }
  return [...groups].map(([key, g]) => {
    const [kind, who, rule] = key.split('|');
    const where = bucketsText([...g.buckets]);
    const was = [...g.was].join(', or ');
    return kind === 'public'
      ? `${who} reads in ${where} that match ${rule} then get access without authentication${who === 'Signed' ? ' (the proxy does not check their signature)' : ''}; before, ${was}`
      : `Requests in ${where} that match ${rule} then get refused; before, ${was}`;
  });
}

/** Where the requests that `held` decided go once it is deleted: named, never assumed. */
export function fateLines(cmp: Comparison, held: AdmissionBlock): string[] {
  if (cmp.uncertain) return [UNCERTAIN];
  const allow = held.action === 'allow-anonymous';
  const out = new Map<string, number>();
  for (const s of cmp.shifts) {
    if (s.before.rule !== held.name || (allow && !READS.has(s.method))) continue;
    const a = s.after;
    if (a.kind === 'public') out.set(`get access without authentication through ${a.rule}`, 0);
    else if (a.kind === 'refused') out.set(`are refused by ${a.rule}`, 1);
    else out.set(`${a.rule ? `go to authentication through ${a.rule}` : 'go to authentication'}${allow && !s.signed ? ', which refuses an unsigned request unless the proxy has open access' : ''}`, 2);
  }
  // Access first, then refusals, then authentication.
  return [...out].sort((x, y) => x[1] - y[1]).map(([t]) => t);
}
