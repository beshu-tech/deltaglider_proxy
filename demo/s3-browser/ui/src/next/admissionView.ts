// Pure logic of Settings › Request Rules on the new interface: rows, the rule form, list edits and the words of each change. No React, no I/O.
// Server facts: src/admission/{evaluator,mod,grant,spec}.rs; each effect text names its source in its test.
import type { AdmissionBlock, AdminConfig } from '../adminApi';
import { METHODS } from '../schemas/admissionSchema';
import { sourceIpMatch, sourceIpProblem, sourceIpText } from '../sourceIpField';
import { fieldSentence } from './usersView';

type Action = AdmissionBlock['action'];
export type ActionKind = 'deny' | 'reject' | 'allow-anonymous' | 'continue';
export type Signed = 'any' | 'signed' | 'unsigned';
export type Method = (typeof METHODS)[number];

const plural = (n: number, one: string, many = `${one}s`) => `${n} ${n === 1 ? one : many}`;
const RESERVED = 'public-prefix:';

export function actionKind(a: Action): ActionKind {
  return typeof a === 'string' ? a : 'reject';
}

/** The action as a row shows it. */
export function actionText(a: Action): string {
  if (typeof a !== 'string') return `Reject (${a.status})`;
  return { deny: 'Deny (403)', 'allow-anonymous': 'Allow without authentication', continue: 'Go to authentication' }[a];
}

/** The conditions of a rule, or what it matches when it has none. */
function conditionsText(b: AdmissionBlock): string {
  const m = b.match;
  const out: string[] = [];
  if (m.method?.length) out.push(m.method.join(', '));
  const ips = m.source_ip_list ?? [];
  if (ips.length === 1) out.push(`from ${ips[0]}`);
  else if (ips.length > 1) out.push(`from ${plural(ips.length, 'address', 'addresses')}`);
  if (m.bucket) out.push(`bucket ${m.bucket}`);
  if (m.path_glob) out.push(`keys ${m.path_glob}`);
  const signed = effectiveSigned(b);
  if (signed === 'signed') out.push('signed only');
  if (signed === 'unsigned') out.push('unsigned only');
  return out.length > 0 ? out.join(' · ') : 'every request';
}

export function ruleRow(b: AdmissionBlock): { title: string; subtitle: string } {
  return { title: b.name, subtitle: `${actionText(b.action)} · ${conditionsText(b)}` };
}

/** Which requests a rule can match by signature: an allow-anonymous rule with no choice matches unsigned ones only (evaluator.rs request_facts_match). */
export function effectiveSigned(b: AdmissionBlock): Signed {
  const a = b.match.authenticated;
  if (a === true) return 'signed';
  if (a === false || actionKind(b.action) === 'allow-anonymous') return 'unsigned';
  return 'any';
}

/** A public-access rule: the server makes one for each bucket with public prefixes, in the order of their names (mod.rs from_config_parts). */
export interface PublicRule {
  name: string;
  bucket: string;
  subtitle: string;
}

export function publicRules(policies: AdminConfig['bucket_policies'] | undefined): PublicRule[] {
  return Object.entries(policies ?? {})
    .filter(([, p]) => (p.public_prefixes ?? []).length > 0)
    .map(([bucket, p]) => {
      const prefixes = (p.public_prefixes ?? []).map((x) => (x === '' ? 'the whole bucket' : x));
      return { name: `${RESERVED}${bucket.toLowerCase()}`, bucket, subtitle: `Unsigned reads and listings · ${prefixes.join(', ')}` };
    })
    .sort((a, b) => (a.name < b.name ? -1 : a.name > b.name ? 1 : 0));
}

// ── The rule form ────────────────────────────────────────────────

export interface RuleForm {
  name: string;
  methods: Method[];
  /** One address or network per line. */
  ips: string;
  bucket: string;
  glob: string;
  signed: Signed;
  action: ActionKind;
  status: string;
  message: string;
}

export function ruleFormOf(b: AdmissionBlock | null): RuleForm {
  const m = b?.match ?? {};
  const a = b?.action ?? 'deny';
  return {
    name: b?.name ?? '',
    methods: (m.method ?? []).map((x) => x.toUpperCase()).filter((x): x is Method => (METHODS as readonly string[]).includes(x)),
    ips: sourceIpText(m),
    bucket: m.bucket ?? '',
    glob: m.path_glob ?? '',
    signed: m.authenticated === undefined ? 'any' : m.authenticated ? 'signed' : 'unsigned',
    action: actionKind(a),
    status: typeof a === 'string' ? '503' : String(a.status),
    message: typeof a === 'string' ? '' : a.message ?? '',
  };
}

export type RuleField = 'name' | 'ips' | 'status';

/** The field errors of the form, as the server validates a rule (spec.rs AdmissionSpec::validate). */
export function ruleErrors(f: RuleForm, otherNames: string[]): Partial<Record<RuleField, string>> {
  const out: Partial<Record<RuleField, string>> = {};
  const name = f.name.trim();
  if (name === '') out.name = 'Enter a name';
  else if (name.length > 128) out.name = 'Use 128 characters or fewer';
  else if (!/^[A-Za-z0-9_:.-]+$/.test(name)) out.name = 'Use letters, digits and _ : . - only';
  else if (name.startsWith(RESERVED)) out.name = `Names that start with ${RESERVED} belong to the public-access rules`;
  else if (otherNames.includes(name)) out.name = `A rule named ${name} exists`;
  const ips = sourceIpProblem(f.ips);
  if (ips) out.ips = fieldSentence(ips);
  if (f.action === 'reject' && !/^[45]\d\d$/.test(f.status.trim())) out.status = 'Enter a status from 400 to 599';
  return out;
}

/** The rule the form describes; an empty field sets no condition. */
export function blockOf(f: RuleForm): AdmissionBlock {
  const match: AdmissionBlock['match'] = {};
  if (f.methods.length > 0) match.method = METHODS.filter((m) => f.methods.includes(m));
  const ips = sourceIpMatch(f.ips).source_ip_list;
  if (ips) match.source_ip_list = ips;
  if (f.bucket.trim()) match.bucket = f.bucket.trim();
  if (f.glob.trim()) match.path_glob = f.glob.trim();
  if (f.signed !== 'any') match.authenticated = f.signed === 'signed';
  const action: Action =
    f.action === 'reject' ? { type: 'reject', status: Number(f.status.trim()), ...(f.message.trim() ? { message: f.message.trim() } : {}) } : f.action;
  return { name: f.name.trim(), match, action };
}

// ── List edits: each finds the rule as the user saw it; null when it changed ──

const same = (a: AdmissionBlock, b: AdmissionBlock) => JSON.stringify(a) === JSON.stringify(b);
const indexOf = (list: AdmissionBlock[], held: AdmissionBlock) => {
  const i = list.findIndex((b) => b.name === held.name);
  return i !== -1 && same(list[i], held) ? i : -1;
};

/** Add `next` at the end (held null), or replace `held` in place. */
export function withRule(list: AdmissionBlock[], held: AdmissionBlock | null, next: AdmissionBlock): AdmissionBlock[] | null {
  const taken = list.some((b) => b.name === next.name && b.name !== held?.name);
  if (taken) return null;
  if (held === null) return [...list, next];
  const i = indexOf(list, held);
  return i === -1 ? null : list.map((b, j) => (j === i ? next : b));
}

export function withoutRule(list: AdmissionBlock[], held: AdmissionBlock): AdmissionBlock[] | null {
  const i = indexOf(list, held);
  return i === -1 ? null : list.filter((_, j) => j !== i);
}

/** Swap `held` with the neighbour the user saw next to it; null when either changed or they are no longer next to each other. */
export function moved(list: AdmissionBlock[], held: AdmissionBlock, neighbour: AdmissionBlock, dir: 'up' | 'down'): AdmissionBlock[] | null {
  const i = indexOf(list, held);
  const j = dir === 'up' ? i - 1 : i + 1;
  if (i === -1 || j < 0 || j >= list.length || !same(list[j], neighbour)) return null;
  const out = [...list];
  [out[i], out[j]] = [out[j], out[i]];
  return out;
}

// ── The words of a change ─────────────────────────────────────────

/** A rule with no method, address, bucket or key: it matches every request of its kind (signed, unsigned, or both). */
export function isCatchAll(b: AdmissionBlock): boolean {
  const m = b.match;
  return !m.method?.length && !m.source_ip_list?.length && !m.bucket && !m.path_glob;
}

const WHO: Record<Signed, string> = { any: 'Every S3 request', signed: 'Every signed S3 request', unsigned: 'Every unsigned S3 request' };
const SETTINGS_OPEN = 'Settings stay open: request rules do not check the admin pages, so you can change the rule here';

/** What a matching request gets. */
function effectText(a: Action): string {
  switch (actionKind(a)) {
    case 'deny':
      return 'a 403 Access Denied answer';
    case 'reject':
      return `a ${(a as { status: number }).status} answer`;
    case 'allow-anonymous':
      return 'access as the anonymous user, without authentication';
    default:
      return 'authentication, with no later rule checked';
  }
}

/**
 * The warning of a rule that matches every request of its kind, or null.
 * `below`: the names of the rules after it; `publicCount`: the public-access rules.
 */
export function catchAllText(b: AdmissionBlock, below: string[], publicCount: number): string | null {
  if (!isCatchAll(b)) return null;
  const signed = effectiveSigned(b);
  const who = WHO[signed];
  const out: string[] = [];
  switch (actionKind(b.action)) {
    case 'deny':
    case 'reject':
      out.push(`${who} gets ${effectText(b.action)}, the requests of the Objects view and of every S3 client included`, SETTINGS_OPEN);
      break;
    case 'allow-anonymous':
      // grant.rs: a read or a listing of the requested bucket and key, never a write; open access skips the rule (auth.rs).
      out.push(
        signed === 'signed'
          ? `${who} runs as the anonymous user instead of its own user: it can read and list every object of every bucket and write nothing. With open access the rule changes nothing`
          : `${who} runs as the anonymous user: anyone can read and list every object of every bucket without credentials. The rule grants no write`,
      );
      break;
    default:
      out.push(`${who} goes to authentication`);
  }
  // A public-access rule matches unsigned reads only (evaluator.rs match_public_prefix_grant).
  const skipped = [...below, ...(signed === 'signed' ? [] : publicCount > 0 ? [`${plural(publicCount, 'public-access rule')}`] : [])];
  if (skipped.length > 0) out.push(`${signed === 'any' ? 'These rules never match' : `For ${signed === 'signed' ? 'a signed' : 'an unsigned'} request these rules never match`}: ${skipped.join(', ')}`);
  return out.join('. ');
}

/** The confirmation of Delete Rule: what the requests it matched get after it. */
export function deleteText(list: AdmissionBlock[], held: AdmissionBlock, publicCount: number): string {
  const i = list.findIndex((b) => b.name === held.name);
  const rest = list.length - i - 1;
  const next = [rest > 0 ? `the ${plural(rest, 'rule')} below it` : '', publicCount > 0 ? 'the public-access rules' : ''].filter(Boolean);
  const onward = next.length > 0 ? `${next.join(' and ')}, then authentication` : 'authentication';
  const out: string[] = [];
  switch (actionKind(held.action)) {
    case 'deny':
    case 'reject':
      out.push(`Requests that match it are no longer refused here. They go on to ${onward}`);
      break;
    case 'allow-anonymous': {
      out.push(`Unsigned requests that match it no longer get access without authentication. They go on to ${onward}, which refuses them unless the proxy has open access`);
      const lastAllow = !list.some((b) => b.name !== held.name && actionKind(b.action) === 'allow-anonymous');
      if (lastAllow && publicCount === 0) out.push('No rule then admits unsigned requests');
      break;
    }
    default:
      out.push(`Requests that match it are checked against ${next.length > 0 ? next.join(' and ') : 'no other rule'} too`);
  }
  out.push('The change applies to the next request');
  return out.join('. ');
}

/** True when no request can match both rules: other buckets, or one signed and one unsigned. Methods and addresses are not compared (a form POST matches PUT and POST). */
function disjoint(a: AdmissionBlock, b: AdmissionBlock): boolean {
  const ba = a.match.bucket?.toLowerCase();
  const bb = b.match.bucket?.toLowerCase();
  if (ba && bb && ba !== bb) return true;
  const sa = effectiveSigned(a);
  const sb = effectiveSigned(b);
  return sa !== 'any' && sb !== 'any' && sa !== sb;
}

/** The confirmation of a move that can change the first match, or null when the order does not change what any request gets. */
export function moveText(held: AdmissionBlock, neighbour: AdmissionBlock, dir: 'up' | 'down'): string | null {
  if (same({ ...held, name: '' }, { ...neighbour, name: '' }) || JSON.stringify(held.action) === JSON.stringify(neighbour.action) || disjoint(held, neighbour)) return null;
  const [first, second] = dir === 'up' ? [held, neighbour] : [neighbour, held];
  return `A request that matches both ${first.name} and ${second.name} then gets ${effectText(first.action)} (${first.name}), not ${effectText(second.action)} (${second.name}). The change applies to the next request`;
}
