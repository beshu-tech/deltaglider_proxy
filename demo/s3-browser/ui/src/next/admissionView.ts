import type { MergeOptions, RowForm } from './settingWrite';
// Pure logic of Settings › Request Rules on the new interface: rows, the rule form, list edits and the words of each change. No React, no I/O.
// Server facts: src/admission/{evaluator,mod,grant,spec}.rs; each effect text names its source in its test.
import type { AdmissionBlock, AdminConfig } from '../adminApi';
import { METHODS, REFUSES_EVERY_REQUEST, refusesWithoutCondition } from '../schemas/admissionSchema';
import { sourceIpMatch, sourceIpProblem, sourceIpText } from '../sourceIpField';
import { compare, effectKey, exposureLines, fateLines, has, matchesAllKeys, matchesEveryAddress, UNCERTAIN, type PublicGrant } from './admissionEffect';
import { fieldSentence } from './usersView';
import { quantity as plural } from '../utils';

type Action = AdmissionBlock['action'];
export type ActionKind = 'deny' | 'reject' | 'allow-anonymous' | 'continue';
export type Signed = 'any' | 'signed' | 'unsigned';
type Method = (typeof METHODS)[number];

const RESERVED = 'public-prefix:';

function actionKind(a: Action): ActionKind {
  return typeof a === 'string' ? a : 'reject';
}

/** The action as a row shows it. */
function actionText(a: Action): string {
  if (typeof a !== 'string') return `Reject (${a.status})`;
  return { deny: 'Deny (403)', 'allow-anonymous': 'Allow without authentication', continue: 'Go to authentication' }[a];
}

/** The conditions of a rule, or what it matches when it has none. */
function conditionsText(b: AdmissionBlock): string {
  const m = b.match;
  const out: string[] = [];
  // Rules the form cannot make but the API accepts: an empty value is a condition (evaluator.rs:200-201, :234-245).
  if (m.source_ip_list?.length === 0) return 'matches no request';
  if (m.method?.length) out.push(m.method.join(', '));
  const ips = m.source_ip_list ?? [];
  if (ips.length === 1) out.push(`from ${ips[0]}`);
  else if (ips.length > 1) out.push(`from ${plural(ips.length, 'address', 'addresses')}`);
  if (m.bucket === '') out.push('only the bucket list');
  else if (has(m.bucket)) out.push(`bucket ${m.bucket}`);
  if (m.path_glob === '') out.push('no object key');
  else if (has(m.path_glob)) out.push(`keys ${m.path_glob}`);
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

export type RuleField = 'name' | 'ips' | 'status' | 'signed' | 'match';

/** The rules run before the signature check, so an allow rule for signed requests would admit any Authorization header. */
export const SIGNED_ALLOW = 'Allow without authentication cannot be for signed requests only: the proxy does not check the signature of a request that this action admits. Choose Unsigned only, or Signed or unsigned';

/** The field errors of the form, as the server validates a rule (spec.rs AdmissionSpec::validate). */
export function ruleErrors(f: RuleForm, otherNames: string[], held?: AdmissionBlock | null): Partial<Record<RuleField, string>> {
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
  if (f.action === 'allow-anonymous' && f.signed === 'signed') out.signed = SIGNED_ALLOW;
  // A rule that already refuses every request stays editable (its owner chose that).
  const heldRefusesAll = held ? refusesWithoutCondition(held.match, held.action) : false;
  if (!heldRefusesAll && refusesWithoutCondition(blockOf(f).match, f.action)) out.match = REFUSES_EVERY_REQUEST;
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

const ALL_METHODS = METHODS.length;

/**
 * A rule that matches every request of its kind (signed, unsigned, or both): no bucket, and each other condition
 * absent or covering all (every method, or for an allow rule a read; every address; every key).
 */
export function isCatchAll(b: AdmissionBlock): boolean {
  const m = b.match;
  const methods = m.method?.map((x) => x.toUpperCase());
  const allow = actionKind(b.action) === 'allow-anonymous';
  const everyMethod = !has(methods) || new Set(methods).size >= ALL_METHODS || (allow && (methods.includes('GET') || methods.includes('HEAD')));
  const everyone = !has(m.source_ip_list) || matchesEveryAddress(m.source_ip_list);
  const everyKey = !has(m.path_glob) || matchesAllKeys(m.path_glob);
  return !has(m.bucket) && everyMethod && everyone && everyKey;
}

const WHO: Record<Signed, string> = { any: 'Every S3 request', signed: 'Every signed S3 request', unsigned: 'Every unsigned S3 request' };
/** What the rules check, and what they skip (demo.rs:384-401; objects.rs:151: an admin or open-access session is Unrestricted). */
const SCOPE = 'S3 clients, presigned and share links, and the Objects view included. Only the admin API’s object routes skip the rules for an admin session or with open access: bulk copy, move and delete jobs, ZIP download, full listing and search';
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
      out.push(`${who} gets ${effectText(b.action)}: ${SCOPE}`, SETTINGS_OPEN);
      break;
    case 'allow-anonymous':
      // grant.rs: a read or a listing of the requested bucket and key, never a write; auth.rs: no signature check on this path, and open access returns first.
      out.push(`${who} runs as the anonymous user: anyone can read and list every object of every bucket without credentials. The rule grants no write`);
      break;
    default:
      out.push(`${who} goes to authentication`);
  }
  // A public-access rule matches unsigned reads only (evaluator.rs match_public_prefix_grant).
  const skipped = [...below, ...(signed === 'signed' ? [] : publicCount > 0 ? [`${plural(publicCount, 'public-access rule')}`] : [])];
  if (skipped.length > 0) out.push(`${signed === 'any' ? 'These rules never match' : `For ${signed === 'signed' ? 'a signed' : 'an unsigned'} request these rules never match`}: ${skipped.join(', ')}`);
  return out.join('. ');
}

/** An allow rule with no bucket reaches every bucket: said on every add or edit of one, or null. */
function noBucketText(b: AdmissionBlock): string | null {
  const m = b.match;
  const methods = m.method?.map((x) => x.toUpperCase());
  if (actionKind(b.action) !== 'allow-anonymous' || has(m.bucket) || m.source_ip_list?.length === 0 || isCatchAll(b) || (methods && !methods.some((x) => x === 'GET' || x === 'HEAD'))) return null;
  const who = 'unsigned reads';
  const keys = has(m.path_glob) && !matchesAllKeys(m.path_glob) ? ` of keys that match ${m.path_glob}` : '';
  const from = has(m.source_ip_list) && !matchesEveryAddress(m.source_ip_list) ? ' from its source addresses' : '';
  return `This rule names no bucket: in every bucket, ${who}${keys}${from} get access without authentication`;
}

/** The effect of `after` replacing `before`: the sentences to confirm, or null when it gives no access and refuses nothing new. */
/** What the effect of a change depends on besides the rules: the public-access rules, and whether the proxy has open access. */
export interface Setting {
  pub: PublicGrant[];
  open: boolean;
}
const CLOSED = (pub: PublicGrant[]): Setting => ({ pub, open: false });
const settingOf = (s: PublicGrant[] | Setting): Setting => (Array.isArray(s) ? CLOSED(s) : s);

/** The words of a change and the effect itself: a write asks again when the effect on the list it changes is another. */
export interface Effect {
  text: string | null;
  key: string;
  /** It gives access without credentials, or refuses requests that were not refused. */
  exposes: boolean;
}

function changeEffect(before: AdmissionBlock[], after: AdmissionBlock[], s: Setting, block: AdmissionBlock | null): Effect {
  const i = block ? after.findIndex((b) => b.name === block.name) : -1;
  const cmp = compare(before, after, s.pub, s.open);
  const exposure = exposureLines(cmp);
  const lines = [block ? catchAllText(block, after.slice(i + 1).map((b) => b.name), s.pub.length) : null, block ? noBucketText(block) : null, ...exposure].filter((x): x is string => Boolean(x));
  const text = lines.length > 0 ? lines.join('. ') : null;
  return { text, key: `${effectKey(cmp)}\n${text ?? ''}`, exposes: exposure.length > 0 };
}

const NONE: Effect = { text: null, key: '', exposes: false };

/** Add Rule or Edit Rule on `list`; an unchanged rule saves quietly. */
export function ruleChange(list: AdmissionBlock[], held: AdmissionBlock | null, block: AdmissionBlock, s: PublicGrant[] | Setting): Effect {
  if (held && same(held, block)) return NONE;
  const next = withRule(list, held, block);
  return next ? changeEffect(list, next, settingOf(s), block) : NONE;
}

/** The warning of Add Rule or Edit Rule on `list`, or null. */
export function ruleChangeText(list: AdmissionBlock[], held: AdmissionBlock | null, block: AdmissionBlock, s: PublicGrant[] | Setting): string | null {
  return ruleChange(list, held, block, s).text;
}

/** Delete Rule: where the requests it decided go next, and what that gives access to. */
export function deleteEffect(list: AdmissionBlock[], held: AdmissionBlock, s: PublicGrant[] | Setting): Effect {
  const { pub, open } = settingOf(s);
  const after = withoutRule(list, held) ?? list;
  const cmp = compare(list, after, pub, open);
  const exposure = exposureLines(cmp);
  if (cmp.uncertain) return { text: `${UNCERTAIN}. The change applies to the next request`, key: 'uncertain', exposes: true };
  const who = { any: 'Requests', signed: 'Signed requests', unsigned: 'Unsigned requests' }[effectiveSigned(held)];
  const allow = actionKind(held.action) === 'allow-anonymous';
  const fate = fateLines(cmp, held);
  const out = [fate.length > 0 ? `${allow ? who.replace('requests', 'reads') : who} that match it then ${fate.join(', or ')}` : 'No request gets another answer'];
  out.push(...exposure, 'The change applies to the next request');
  const text = out.join('. ');
  return { text, key: `${effectKey(cmp)}\n${text}`, exposes: exposure.length > 0 };
}

export function deleteText(list: AdmissionBlock[], held: AdmissionBlock, s: PublicGrant[] | Setting): string {
  return deleteEffect(list, held, s).text ?? '';
}

/** True when no request can match both rules: other buckets (an exact name each), or one signed and one unsigned. Methods and addresses are not compared (a form POST matches PUT and POST). */
function disjoint(a: AdmissionBlock, b: AdmissionBlock): boolean {
  const ba = a.match.bucket?.toLowerCase();
  const bb = b.match.bucket?.toLowerCase();
  if (has(ba) && has(bb) && ba !== bb) return true;
  const sa = effectiveSigned(a);
  const sb = effectiveSigned(b);
  return sa !== 'any' && sb !== 'any' && sa !== sb;
}

/** A move: the first match it changes, and what that gives access to or refuses; no text when no answer changes. */
export function moveEffect(list: AdmissionBlock[], held: AdmissionBlock, neighbour: AdmissionBlock, dir: 'up' | 'down', s: PublicGrant[] | Setting): Effect {
  const { pub, open } = settingOf(s);
  const after = moved(list, held, neighbour, dir);
  const cmp = after ? compare(list, after, pub, open) : null;
  const lines = cmp ? exposureLines(cmp) : [];
  const differ = !(same({ ...held, name: '' }, { ...neighbour, name: '' }) || JSON.stringify(held.action) === JSON.stringify(neighbour.action) || disjoint(held, neighbour));
  if (!differ && lines.length === 0) return { ...NONE, key: cmp ? effectKey(cmp) : '' };
  const [first, second] = dir === 'up' ? [held, neighbour] : [neighbour, held];
  const head = differ ? [`A request that matches both ${first.name} and ${second.name} then gets ${effectText(first.action)} (${first.name}), not ${effectText(second.action)} (${second.name})`] : [];
  const text = [...head, ...lines, 'The change applies to the next request'].join('. ');
  return { text, key: `${cmp ? effectKey(cmp) : ''}\n${text}`, exposes: lines.length > 0 };
}

export function moveText(list: AdmissionBlock[], held: AdmissionBlock, neighbour: AdmissionBlock, dir: 'up' | 'down', s: PublicGrant[] | Setting): string | null {
  return moveEffect(list, held, neighbour, dir, s).text;
}

/** The note under the rule groups: what the rules check, what they skip, and how a change applies. */
export const RULES_SCOPE_NOTE = [
  'Rules check every S3 request: S3 clients, presigned and share links (signed requests), and the Objects view.',
  'They do not check Settings, so a rule cannot lock you out of this page.',
  'They do not check the admin API’s object routes for an admin session or with open access: bulk copy, move and delete jobs, ZIP download, full listing and search.',
  'A change applies to the next request, also on open connections. It applies on this proxy only: other instances keep their own rules.',
].join('\n\n');

export const ADMISSION_ROW_MERGE: MergeOptions = { labels: { action: 'Then', match: 'When a request matches' } };

/** The form of Add Rule and Edit Rule of a request rule. */
export const ADMISSION_FORM: RowForm<AdmissionBlock, RuleForm> = { formOf: (row) => ruleFormOf(row), rowOf: (form) => blockOf(form), merge: ADMISSION_ROW_MERGE };
