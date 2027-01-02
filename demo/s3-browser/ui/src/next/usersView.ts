// Pure logic of Settings › Users on the new interface: no React, no I/O.
import type { CannedPolicy, CreateUserRequest, IamGroup, IamPermission, IamUser } from '../adminApi';
import { effectiveActions } from '../components/permissionActions';
import { getConditionArray, getConditionValue, otherConditions } from '../components/permissionConditions';
import { permissionsToRows, rowsToPermissions } from '../components/permissionRows';
import { invalidPatternWarnings } from '../components/permissionWarnings';
import type { TableSort } from '../kit/logic';
import { filterItems, DENIED_LABEL } from '../masterDetailFilter';
import { accessState } from '../accessState';
import { iamNameError } from '../userName';
import { FULL_ACCESS_PRESET } from '../userPresets';
import { quantity as plural } from '../utils';
import { parseRowsArray, type PrefixRow } from '../conditionPrefixRows';
import type { RowForm } from './settingWrite';

/** A permission rule as its dialog merges it; a group's rule also carries the group's members, as a write gives the rule to them. */
export type RuleRow = IamPermission & { member_ids?: number[] };

type Conditions = NonNullable<IamPermission['conditions']>;

/** A single sentence as a field message: no final period (a trailing "..", as in ". or ..", stays). */
export function fieldSentence(text: string): string {
  return text.endsWith('..') ? text : text.replace(/\.$/, '');
}


/** "a", "a and b", "a, b and c". */
function joinAnd(words: string[]): string {
  if (words.length <= 1) return words.join('');
  return `${words.slice(0, -1).join(', ')} and ${words[words.length - 1]}`;
}

const isDeny = (p: Pick<IamPermission, 'effect'>) => (p.effect ?? 'Allow').toLowerCase() === 'deny';

/** An Allow of every action on every resource, and no Deny: the user is an administrator. */
export function grantsFullAdmin(perms: IamPermission[]): boolean {
  return accessState(perms) === 'full';
}

/** The Access column: the user's own rules in a few words (group rules are in the Groups column). */
export function accessSummary(user: Pick<IamUser, 'permissions' | 'group_ids' | 'mapped_group_ids' | 'auth_source'>, presets: CannedPolicy[] = []): string {
  if (user.permissions.length === 0) {
    if ((user.group_ids?.length ?? 0) + (user.mapped_group_ids?.length ?? 0) > 0) return 'Group rules only';
    return user.auth_source === 'external' ? 'Set at sign-in' : 'No access';
  }
  if (accessState(user.permissions) === 'denied') return DENIED_LABEL;
  if (grantsFullAdmin(user.permissions)) return FULL_ACCESS_PRESET;
  return presetNameOf(user.permissions, presets) ?? plural(user.permissions.length, 'rule');
}

/** The name of the preset whose rules the user has, or null. Both IAM interfaces label a user through it. */
export function presetNameOf(permissions: IamPermission[], presets: CannedPolicy[]): string | null {
  return presets.find((p) => sameRules(permissions, normalizeRules(p.permissions)))?.name ?? null;
}

/** The groups that mapping rules give the user and that no admin gave, by name (read-only). */
export function mappedGroupsOf(user: Pick<IamUser, 'id' | 'group_ids' | 'mapped_group_ids'>, groups: IamGroup[]): IamGroup[] {
  const stored = new Set(groupsOf(user, groups).map((g) => g.id));
  const ids = new Set(user.mapped_group_ids ?? []);
  return groups.filter((g) => ids.has(g.id) && !stored.has(g.id)).sort((a, b) => a.name.localeCompare(b.name));
}

/** The groups that an admin gave the user, by name. */
export function groupsOf(user: Pick<IamUser, 'id' | 'group_ids'>, groups: IamGroup[]): IamGroup[] {
  const ids = new Set(user.group_ids ?? []);
  return groups.filter((g) => ids.has(g.id) || g.member_ids.includes(user.id)).sort((a, b) => a.name.localeCompare(b.name));
}

/** The prefix of a stand-in key (`STAND_IN_KEY_PREFIX` in `iam/keygen.rs`): a config sync gave this user's key to another user. */
const STAND_IN_KEY_PREFIX = 'DISABLED-DUPLICATE-';

/** The user's access key is a stand-in: it signs nothing until a rotation gives a new one. */
export const hasStandInKey = (user: Pick<IamUser, 'access_key_id'>): boolean => user.access_key_id.startsWith(STAND_IN_KEY_PREFIX);

/** Why a stand-in key signs nothing, and the fix. Both interfaces show it. */
export const STAND_IN_KEY_TEXT =
  'This access key signs nothing: a config sync gave the same key to another user. Give the user a new secret key, and the proxy gives it a new access key ID too';

/** The Groups column: the groups an admin gave, then the ones a mapping rule gives, marked as such. */
export function groupsColumnText(user: Pick<IamUser, 'id' | 'group_ids' | 'mapped_group_ids'>, groups: IamGroup[]): string {
  return [...groupsOf(user, groups).map((g) => g.name), ...mappedGroupsOf(user, groups).map((g) => `${g.name} (mapping rule)`)].join(', ');
}

/** The members of a group: listed by the group, by the user, or given by a mapping rule. */
export function memberCount(group: Pick<IamGroup, 'id' | 'member_ids'>, users: readonly Pick<IamUser, 'id' | 'group_ids' | 'mapped_group_ids'>[]): number {
  const ids = new Set(group.member_ids);
  for (const u of users) if ((u.group_ids ?? []).includes(group.id) || (u.mapped_group_ids ?? []).includes(group.id)) ids.add(u.id);
  return ids.size;
}

/** "3 rules · 2 members" under a group row. */
export function groupSubtitle(group: IamGroup, users: readonly IamUser[]): string {
  return `${plural(group.permissions.length, 'rule')} · ${plural(memberCount(group, users), 'member')}`;
}

export type UserColumn = 'name' | 'status';
const DEFAULT_SORT: TableSort<UserColumn> = { column: 'name', order: 'ascend' };

function params(search: string): URLSearchParams {
  return new URLSearchParams(search.startsWith('?') ? search.slice(1) : search);
}

/** The list state in a query string: the filter (`?q=`) and the sort (`?sort=status-desc`). */
export function parseUsersQuery(search: string): { q: string; sort: TableSort<UserColumn> } {
  const p = params(search);
  const [column, dir] = (p.get('sort') ?? '').split('-');
  const sort = column === 'name' || column === 'status' ? { column, order: dir === 'desc' ? 'descend' : 'ascend' } as const : DEFAULT_SORT;
  return { q: p.get('q') ?? '', sort };
}

/** The `?sort=` value, or '' for the default (names A–Z). */
export function userSortValue(sort: TableSort<UserColumn>): string {
  if (sort.column === DEFAULT_SORT.column && sort.order === DEFAULT_SORT.order) return '';
  return `${sort.column}-${sort.order === 'descend' ? 'desc' : 'asc'}`;
}

/** The rows to show: filtered by name or access key ID, then sorted (status: enabled first, then names). */
export function visibleUsers(users: IamUser[], q: string, sort: TableSort<UserColumn>): IamUser[] {
  const shown = filterItems(users, q.trim(), (u) => [u.name, u.access_key_id]);
  const byName = (a: IamUser, b: IamUser) => a.name.localeCompare(b.name);
  const cmp =
    sort.column === 'status'
      ? (a: IamUser, b: IamUser) => Number(b.enabled) - Number(a.enabled) || byName(a, b)
      : byName;
  const sorted = [...shown].sort(cmp);
  return sort.order === 'descend' ? sorted.reverse() : sorted;
}

const ACTION_WORDS: Record<string, string> = { list: 'list', read: 'read', write: 'write', delete: 'delete', admin: 'manage buckets' };
const ACTION_ORDER = ['list', 'read', 'write', 'delete', 'admin'];

function actionWords(actions: string[]): string[] {
  const held = effectiveActions(actions);
  return ACTION_ORDER.filter((a) => held.has(a)).map((a) => ACTION_WORDS[a]);
}

/** The conditions of a rule in a few words each ("only from 10.0.0.0/8"). */
function conditionWords(conditions: Conditions | undefined): string[] {
  const out: string[] = [];
  const ip = getConditionValue(conditions, 'IpAddress', 'aws:SourceIp');
  if (ip) out.push(`only from ${ip}`);
  const prefixes = getConditionArray(conditions, 'StringLike', 's3:prefix');
  if (prefixes.length > 0) out.push(`lists only ${prefixes.map((p) => (p === '' ? 'the bucket root' : p)).join(', ')}`);
  const other = otherConditions(conditions).length;
  if (other > 0) out.push(plural(other, 'more condition'));
  return out;
}

/** The subtitle of a rule row: its actions, then its conditions ("Delete · only from 10.0.0.0/8"). */
export function ruleActionsText(rule: Pick<IamPermission, 'actions' | 'conditions'>): string {
  const words = rule.actions.includes('*') ? ['all actions'] : actionWords(rule.actions);
  const head = words.length === 0 ? 'No actions' : words.join(', ');
  return [head.charAt(0).toUpperCase() + head.slice(1), ...conditionWords(rule.conditions)].join(' · ');
}

/** Where a resource pattern points, in words: "in every bucket", "under releases/fw/". */
export function placeWords(pattern: string): string {
  const raw = pattern.trim();
  if (raw === '*') return 'in every bucket';
  const wildcard = raw.endsWith('*');
  const base = wildcard ? raw.slice(0, -1) : raw;
  const bucketOnly = !base.replace(/\/$/, '').includes('/');
  if (bucketOnly) return `in ${base.replace(/\/$/, '')}`;
  if (!wildcard) return `on ${raw}`;
  return base.endsWith('/') ? `under ${base}` : `on names that start with ${base}`;
}

/** The rule as one plain sentence, for the live summary of the rule dialog. */
export function ruleSentence(subject: string, rule: Pick<IamPermission, 'effect' | 'actions' | 'resources' | 'conditions'>): string {
  const resources = rule.resources.map((r) => r.trim()).filter(Boolean);
  const verbs = actionWords(rule.actions);
  if (verbs.length === 0 && resources.length === 0) return 'Enter a bucket or prefix and select what the rule allows';
  if (resources.length === 0) return 'Enter a bucket or prefix';
  if (verbs.length === 0) return 'Select at least one action';
  const what = verbs.length === ACTION_ORDER.length ? 'do everything' : joinAnd(verbs);
  const where = resources.length <= 2 ? resources.map(placeWords).join(' and ') : `in ${resources.length} places`;
  const conds = conditionWords(rule.conditions);
  const tail = conds.length > 0 ? `, ${joinAnd(conds)}` : '';
  return `${subject} ${isDeny(rule) ? 'cannot' : 'can'} ${what} ${where}${tail}`;
}

/** What blocks saving a rule: the bad patterns (server rules), and a missing half. */
export function ruleProblems(rule: Pick<IamPermission, 'actions' | 'resources'>): { patterns: string[]; complete: boolean } {
  const patterns = invalidPatternWarnings(rule.resources).map(fieldSentence);
  const complete = effectiveActions(rule.actions).size > 0 && rule.resources.some((r) => r.trim() !== '');
  return { patterns, complete };
}

/** The rule list after an add (`index` null) or an edit, normalized as the classic editor saves it. */
export function withRule(perms: IamPermission[], index: number | null, rule: IamPermission): IamPermission[] {
  return normalizeRules(index === null ? [...perms, rule] : perms.map((p, i) => (i === index ? rule : p)));
}

/** A stored rule list as the editor saves it (ids dropped, patterns normalized). */
export function normalizeRules(perms: IamPermission[]): IamPermission[] {
  return rowsToPermissions(permissionsToRows(perms));
}

/** The rule list without rule `index`. */
export function withoutRule(perms: IamPermission[], index: number): IamPermission[] {
  return normalizeRules(perms.filter((_, i) => i !== index));
}

/** The rule list with `rule` back at `index` (the inverse of withoutRule). */
export function withRuleAt(perms: IamPermission[], index: number, rule: IamPermission): IamPermission[] {
  const at = Math.min(Math.max(index, 0), perms.length);
  return normalizeRules([...perms.slice(0, at), rule, ...perms.slice(at)]);
}

/** True when two rule lists grant the same (ids ignored). */
export function sameRules(a: IamPermission[], b: IamPermission[]): boolean {
  const key = (rules: IamPermission[]) =>
    JSON.stringify(rules.map((r) => [r.effect ?? 'Allow', [...r.actions].sort(), [...r.resources].sort(), r.conditions ?? null]));
  return key(a) === key(b);
}

/** Where a rule held since its dialog opened is now, found by content (the list can refetch); -1 when gone. */
export function ruleIndex(perms: IamPermission[], held: IamPermission): number {
  return perms.findIndex((p) => sameRules([p], [held]));
}


/** The server's access-key-ID rule (`iam::keygen::access_key_id_is_valid`): ASCII, no spaces, not empty. */
export function accessKeyIdError(id: string): string | null {
  if (id === '') return 'Enter the access key ID';
  if (!/^[\x21-\x7e]+$/.test(id)) return 'Use ASCII letters, digits and symbols only, with no spaces';
  return null;
}

export interface NewUserForm {
  name: string;
  keys: 'generate' | 'existing';
  accessKeyId: string;
  secretKey: string;
  /** A group id, or '' for none. */
  groupId: string;
  /** A preset name, or '' for no rules of its own. */
  preset: string;
}

export type NewUserErrors = Partial<Record<'name' | 'accessKeyId' | 'secretKey', string>>;

/**
 * Why the form cannot be sent, per field. The name follows the classic form
 * (`iamNameError`, the server's rule) and must be free; existing keys follow
 * the server's key rules and must not belong to another user.
 */
export function newUserErrors(form: NewUserForm, users: Array<Pick<IamUser, 'name' | 'access_key_id'>>): NewUserErrors {
  const out: NewUserErrors = {};
  const name = form.name.trim();
  const nameError = iamNameError(name);
  if (nameError) out.name = fieldSentence(nameError);
  else if (users.some((u) => u.name === name)) out.name = 'A user with this name exists';
  if (form.keys === 'existing') {
    const id = form.accessKeyId.trim();
    const idError = accessKeyIdError(id);
    if (idError) out.accessKeyId = idError;
    else if (users.some((u) => u.access_key_id === id)) out.accessKeyId = 'Another user has this access key ID';
    if (form.secretKey.trim() === '') out.secretKey = 'Enter the secret access key';
  }
  return out;
}

/** The create request of a valid form: generated keys are left to the server. */
export function createUserRequest(form: NewUserForm, presets: Array<{ name: string; permissions: IamPermission[] }>): CreateUserRequest {
  const preset = presets.find((p) => p.name === form.preset);
  return {
    name: form.name.trim(),
    enabled: true,
    permissions: preset ? normalizeRules(preset.permissions) : [],
    ...(form.keys === 'existing' ? { access_key_id: form.accessKeyId.trim(), secret_access_key: form.secretKey.trim() } : {}),
  };
}

/** What the new user gets, in plain words: "Group Engineering (3 rules) and Read only". */
export function startingAccessText(group: IamGroup | undefined, preset: string): string {
  const rules = group && (group.permissions.length === 0 ? 'no rules' : plural(group.permissions.length, 'rule'));
  const parts = [group ? `Group ${group.name} (${rules})` : null, preset || null].filter(Boolean);
  return parts.length > 0 ? parts.join(' and ') : 'No access';
}

/**
 * The Close and Esc rule of the secret step: they always work. While the
 * secret was not copied or downloaded, the first request asks in place, and
 * a second request closes. Pure.
 */
export function secretCloseStep(state: { saved: boolean; asked: boolean }): 'close' | 'ask' {
  return state.saved || state.asked ? 'close' : 'ask';
}

/** The two keys as environment variables, for "Copy Both Keys". */
export function keysEnvText(accessKeyId: string, secret: string): string {
  return `AWS_ACCESS_KEY_ID=${accessKeyId}\nAWS_SECRET_ACCESS_KEY=${secret}\n`;
}

/** The keys as a shared-credentials profile, for "Download Keys". */
export function keysFile(user: string, accessKeyId: string, secret: string, endpoint: string): { name: string; text: string } {
  return {
    name: `${user}-credentials.ini`,
    text: `[${user}]\naws_access_key_id = ${accessKeyId}\naws_secret_access_key = ${secret}\nendpoint_url = ${endpoint}\n`,
  };
}

/** A SQLite `datetime('now')` text (UTC, no zone) as an ISO time; other text unchanged. */
export function sqliteUtc(text: string): string {
  return /^\d{4}-\d\d-\d\d \d\d:\d\d:\d\d$/.test(text) ? `${text.replace(' ', 'T')}Z` : text;
}

/** Who of a selection joins a group, and who is in it already. */
export function bulkGroupPlan<U extends Pick<IamUser, 'id' | 'group_ids'>>(selected: U[], group: IamGroup): { joining: U[]; already: U[] } {
  const isMember = (u: U) => group.member_ids.includes(u.id) || (u.group_ids ?? []).includes(group.id);
  return { joining: selected.filter((u) => !isMember(u)), already: selected.filter(isMember) };
}

/** What Add to Group does with this selection: "2 users join Engineering; dana is in it already". */
export function bulkGroupSentence(plan: { joining: Array<Pick<IamUser, 'name'>>; already: Array<Pick<IamUser, 'name'>> }, group: Pick<IamGroup, 'name'>): string {
  const { joining, already } = plan;
  const named = already.length <= 2 ? joinAnd(already.map((u) => u.name)) : plural(already.length, 'user');
  if (joining.length === 0) return already.length <= 2 ? `${named} ${already.length === 1 ? 'is' : 'are'} in ${group.name} already` : `All ${named} are in ${group.name} already`;
  const head = `${plural(joining.length, 'user')} ${joining.length === 1 ? 'joins' : 'join'} ${group.name}`;
  if (already.length === 0) return head;
  return `${head}; ${named} ${already.length === 1 ? 'is' : 'are'} in it already`;
}

/** The title of the bulk Add to Group dialog (header capitalization). */
export function bulkGroupTitle(n: number): string {
  return `Add ${plural(n, 'User')} to a Group`;
}

/** The notice after a bulk add. */
export function bulkGroupToast(n: number, group: Pick<IamGroup, 'name'>): string {
  return `${plural(n, 'user')} added to ${group.name}`;
}

/** The notice after a bulk Enable or Disable: "2 users disabled". */
export function bulkEnableToast(n: number, enabled: boolean): string {
  return `${plural(n, 'user')} ${enabled ? 'enabled' : 'disabled'}`;
}

/** The form of a permission rule: the list prefixes are rows and a switch of the classic editor. */
export interface PermissionForm {
  effect: 'Allow' | 'Deny';
  resources: string[];
  actions: string[];
  conditions: IamPermission['conditions'];
  ipText: string;
  prefixes: { rows: PrefixRow[]; includeRoot: boolean };
}

/** The form of Add Permission Rule and Edit Permission Rule. */
export const PERMISSION_FORM: RowForm<RuleRow, PermissionForm> = {
  formOf: (r) => ({
    effect: r?.effect === 'Deny' ? 'Deny' : 'Allow',
    resources: r && r.resources.length > 0 ? r.resources : [''],
    actions: r?.actions ?? [],
    conditions: r?.conditions,
    ipText: getConditionValue(r?.conditions, 'IpAddress', 'aws:SourceIp'),
    prefixes: parseRowsArray(getConditionArray(r?.conditions, 'StringLike', 's3:prefix')),
  }),
  rowOf: (f, from) => ({
    id: 0,
    effect: f.effect,
    actions: f.actions,
    resources: f.resources,
    ...(f.conditions && Object.keys(f.conditions).length > 0 ? { conditions: f.conditions } : {}),
    ...(from?.member_ids ? { member_ids: from.member_ids } : {}),
  }),
};
