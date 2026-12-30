// THE rows that a delete takes with it (the database deletes them with the row), as the page shows them: the confirm names them and the request sends them.
import type { AuthProvider, ExternalIdentity, GroupDependants, IamGroup, MappingRule, ProviderDependants, UserDependants } from '../adminApi';
import { providerLabel, ruleSubject } from './externalAuthView';
import { quantity as plural } from '../utils';

export type CascadeKind = 'group' | 'provider' | 'user';

/** The rows that go with a delete. */
export interface Cascade {
  rules: MappingRule[];
  identities: ExternalIdentity[];
  groups: IamGroup[];
}

/** No rows: what a confirm names before the page read the lists (the delete then refuses until it has them). */
export const NOTHING_GOES: Cascade = { rules: [], identities: [], groups: [] };

/** The cached lists a cascade is read from; a missing list is one the page did not read. */
export interface CascadeLists {
  rules?: readonly MappingRule[];
  identities?: readonly ExternalIdentity[];
  groups?: readonly IamGroup[];
}

/** The lists that a delete of each kind names. */
export const CASCADE_LISTS: Readonly<Record<CascadeKind, ReadonlyArray<keyof CascadeLists>>> = {
  group: ['rules'],
  provider: ['rules', 'identities'],
  user: ['groups', 'identities'],
};

const byId = <T extends { id: number }>(rows: readonly T[]): T[] => [...rows].sort((a, b) => a.id - b.id);

/** The rows that a delete of row `id` takes with it; null when the page lacks a list it needs. */
export function cascadeOf(kind: CascadeKind, id: number, lists: CascadeLists): Cascade | null {
  if (CASCADE_LISTS[kind].some((l) => !lists[l])) return null;
  const rules = lists.rules ?? [];
  const identities = lists.identities ?? [];
  return {
    rules: byId(kind === 'group' ? rules.filter((r) => r.group_id === id) : kind === 'provider' ? rules.filter((r) => r.provider_id === id) : []),
    identities: byId(kind === 'provider' ? identities.filter((i) => i.provider_id === id) : kind === 'user' ? identities.filter((i) => i.user_id === id) : []),
    groups: byId(kind === 'user' ? (lists.groups ?? []).filter((g) => g.member_ids.includes(id)) : []),
  };
}

/** The body of the delete request: the rows of the cascade, each rule with its version. */
export function cascadeBody(kind: 'group', c: Cascade): GroupDependants;
export function cascadeBody(kind: 'provider', c: Cascade): ProviderDependants;
export function cascadeBody(kind: 'user', c: Cascade): UserDependants;
export function cascadeBody(kind: CascadeKind, c: Cascade): GroupDependants | ProviderDependants | UserDependants;
export function cascadeBody(kind: CascadeKind, c: Cascade): GroupDependants | ProviderDependants | UserDependants {
  const mapping_rules = c.rules.map((r) => ({ id: r.id, version: r.version }));
  const identities = c.identities.map((i) => i.id);
  if (kind === 'group') return { mapping_rules };
  if (kind === 'provider') return { mapping_rules, identities };
  return { groups: c.groups.map((g) => g.id), identities };
}

/** How many names a sentence lists before "and N more". */
const SHOWN = 3;
export const listed = (names: readonly string[]): string => (names.length <= SHOWN ? names.join(', ') : `${names.slice(0, SHOWN).join(', ')} and ${names.length - SHOWN} more`);
const isAre = (n: number) => (n === 1 ? 'is' : 'are');

/** A rule in words: what it matches and the provider it applies to. */
export function ruleWords(r: MappingRule, providers: readonly AuthProvider[]): string {
  const p = r.provider_id === null ? null : providers.find((x) => x.id === r.provider_id);
  return `${ruleSubject(r)} (${r.provider_id === null ? 'all providers' : p ? providerLabel(p) : `provider #${r.provider_id}`})`;
}

/** A sign-in link in words: its email, else its subject. */
const linkWords = (i: ExternalIdentity, providers: readonly AuthProvider[]): string => {
  const p = providers.find((x) => x.id === i.provider_id);
  return `${i.email || i.external_sub}${p ? ` (${providerLabel(p)})` : ''}`;
};

/** The sentences of a confirm that name the rows going with the delete; none when nothing goes with it. */
export function cascadeSentences(kind: CascadeKind, c: Cascade, providers: readonly AuthProvider[]): string[] {
  const out: string[] = [];
  const r = c.rules.length;
  const rules = listed(c.rules.map((x) => ruleWords(x, providers)));
  if (kind === 'group' && r > 0) out.push(`${plural(r, 'sign-in mapping rule')} that ${r === 1 ? 'gives' : 'give'} this group ${isAre(r)} deleted with it: ${rules}`);
  if (kind === 'provider' && r > 0) out.push(`${plural(r, 'mapping rule')} for this provider ${isAre(r)} deleted with it: ${rules}`);
  const i = c.identities.length;
  if (kind === 'provider' && i > 0) out.push(`The sign-in links of ${plural(i, 'person', 'people')} to it are deleted: ${listed(c.identities.map((x) => x.email || x.external_sub))}. Their users stay`);
  if (kind === 'user' && c.groups.length > 0) out.push(`It leaves ${plural(c.groups.length, 'group')}: ${listed(c.groups.map((g) => g.name))}`);
  if (kind === 'user' && i > 0) out.push(`Its ${plural(i, 'sign-in link')} ${isAre(i)} deleted: ${listed(c.identities.map((x) => linkWords(x, providers)))}`);
  return out;
}

/** The end of a success toast: " with 2 mapping rules"; empty when nothing went with the row. */
export function cascadeToast(kind: CascadeKind, c: Cascade): string {
  const parts = [...(kind !== 'user' && c.rules.length > 0 ? [plural(c.rules.length, 'mapping rule')] : []), ...(kind !== 'group' && c.identities.length > 0 ? [plural(c.identities.length, 'sign-in link')] : [])];
  return parts.length > 0 ? ` with ${parts.join(' and ')}` : '';
}

/** What changed between the rows a refused delete named and the stored ones, in words; empty when the same rows only moved ids. */
export function cascadeMoved(sent: Cascade, fresh: Cascade, providers: readonly AuthProvider[]): string {
  const out: string[] = [];
  const diff = <T extends { id: number }>(a: readonly T[], b: readonly T[]) => ({
    added: b.filter((x) => !a.some((y) => y.id === x.id)),
    removed: a.filter((x) => !b.some((y) => y.id === x.id)),
  });
  const rules = diff(sent.rules, fresh.rules);
  const rule = (x: MappingRule) => ruleWords(x, providers);
  if (rules.added.length > 0) out.push(`${rules.added.length === 1 ? 'a mapping rule was' : 'mapping rules were'} added: ${listed(rules.added.map(rule))}`);
  if (rules.removed.length > 0) out.push(`${rules.removed.length === 1 ? 'a mapping rule was' : 'mapping rules were'} deleted: ${listed(rules.removed.map(rule))}`);
  const edited = fresh.rules.filter((x) => sent.rules.some((y) => y.id === x.id && y.version !== x.version));
  for (const now of edited) {
    const was = sent.rules.find((y) => y.id === now.id) as MappingRule;
    out.push(`the mapping rule ${rule(was)} changed${rule(was) === rule(now) ? '' : ` to ${rule(now)}`}${was.group_id === now.group_id ? '' : ' and gives another group now'}`);
  }
  const links = diff(sent.identities, fresh.identities);
  const link = (x: ExternalIdentity) => linkWords(x, providers);
  if (links.added.length > 0) out.push(`${plural(links.added.length, 'sign-in link')} ${links.added.length === 1 ? 'was' : 'were'} added: ${listed(links.added.map(link))}`);
  if (links.removed.length > 0) out.push(`${plural(links.removed.length, 'sign-in link')} ${links.removed.length === 1 ? 'was' : 'were'} deleted: ${listed(links.removed.map(link))}`);
  const groups = diff(sent.groups, fresh.groups);
  if (groups.added.length > 0) out.push(`it joined ${listed(groups.added.map((g) => g.name))}`);
  if (groups.removed.length > 0) out.push(`it left ${listed(groups.removed.map((g) => g.name))}`);
  return out.join('; ');
}
