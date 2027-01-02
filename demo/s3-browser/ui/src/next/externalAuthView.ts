import type { MergeOptions, RowForm } from './settingWrite';
// Pure logic of Settings › External Authentication on the new interface: provider and rule forms, their requests, and the words of each change. No React, no I/O.
import type { AuthProvider, ExternalIdentity, IamGroup, MappingRule, ProviderTestForm } from '../adminApi';
import { savingClearsTheSecret, signInProblem, splitSettings, withNetworkPolicy } from '../providerSecret';
import { v } from '../validation';
import { configNameError } from '../configName';
import { fieldSentence } from './usersView';
import { sentenceText } from './errorText';
import { formatDate } from '../dateTime';
import { PROVIDER_LABELS } from '../fieldLabels';


/** The name a person sees: the display name, else the provider name. */
export function providerLabel(p: Pick<AuthProvider, 'name' | 'display_name'>): string {
  return p.display_name || p.name;
}

export function providerSubtitle(p: AuthProvider): string {
  const parts = [p.provider_type.toUpperCase(), p.name, p.enabled ? 'Enabled' : 'Disabled'];
  const problem = signInProblem(p);
  if (problem) parts.push(problem);
  return parts.join(' · ');
}

/** The stored keys that a save drops, when the server refuses the stored settings. */
export function droppedSettings(p: AuthProvider | null): string[] {
  return p?.extra_config_refused ? splitSettings(p.extra_config).dropped : [];
}

export interface ProviderForm {
  name: string;
  displayName: string;
  issuerUrl: string;
  clientId: string;
  /** Empty on edit keeps the stored secret; the stored one is never shown. */
  clientSecret: string;
  scopes: string;
  allowLocal: boolean;
  caCertPath: string;
  enabled: boolean;
}

export function providerFormOf(p: AuthProvider | null): ProviderForm {
  const ca = p?.extra_config?.ca_cert_path;
  return {
    name: p?.name ?? '',
    displayName: p?.display_name ?? '',
    issuerUrl: p?.issuer_url ?? 'https://accounts.google.com',
    clientId: p?.client_id ?? '',
    clientSecret: '',
    scopes: p?.scopes ?? 'openid email profile',
    allowLocal: p?.extra_config?.allow_local === true,
    caCertPath: typeof ca === 'string' ? ca : '',
    enabled: p?.enabled ?? true,
  };
}

const issuerCheck = v.all(v.required('the issuer URL'), v.url());
const clientIdCheck = v.required('the client ID');

/** The field errors of a provider form; a test needs only the issuer and the client ID. */
export function providerErrors(f: ProviderForm): Partial<Record<'name' | 'issuerUrl' | 'clientId', string>> {
  const out: Partial<Record<'name' | 'issuerUrl' | 'clientId', string>> = {};
  const name = configNameError(f.name);
  const issuer = issuerCheck(f.issuerUrl);
  const client = clientIdCheck(f.clientId);
  if (name) out.name = fieldSentence(name);
  if (issuer) out.issuerUrl = fieldSentence(issuer);
  if (client) out.clientId = fieldSentence(client);
  return out;
}

export function createProviderRequest(f: ProviderForm) {
  return {
    name: f.name,
    provider_type: 'oidc',
    enabled: f.enabled,
    display_name: f.displayName || undefined,
    client_id: f.clientId || undefined,
    client_secret: f.clientSecret || undefined,
    issuer_url: f.issuerUrl || undefined,
    scopes: f.scopes,
    extra_config: withNetworkPolicy(undefined, f.allowLocal, f.caCertPath),
  };
}

/** The update: only the fields that differ from `saved` (as the dialog opened it), so a field another admin changed is not sent back. "" clears the display name; a blank secret is left out. */
export function updateProviderPatch(f: ProviderForm, saved: AuthProvider): Record<string, unknown> {
  const held = providerFormOf(saved);
  const patch: Record<string, unknown> = {};
  if (f.name !== held.name) patch.name = f.name;
  if (f.displayName !== held.displayName) patch.display_name = f.displayName;
  if (f.clientId !== held.clientId && f.clientId) patch.client_id = f.clientId;
  if (f.issuerUrl !== held.issuerUrl && f.issuerUrl) patch.issuer_url = f.issuerUrl;
  if (f.scopes !== held.scopes) patch.scopes = f.scopes;
  // Refused stored settings: every save repairs them with the known keys.
  if (saved.extra_config_refused || f.allowLocal !== held.allowLocal || f.caCertPath.trim() !== held.caCertPath.trim()) {
    patch.extra_config = withNetworkPolicy(saved.extra_config, f.allowLocal, f.caCertPath);
  }
  if (f.clientSecret) patch.client_secret = f.clientSecret;
  return patch;
}

/** The provider that an Edit saves: `from` with the fields the form changed (the merge row of the dialog). */
export function providerRowOf(f: ProviderForm, from: AuthProvider): AuthProvider {
  return { ...from, ...updateProviderPatch(f, from) };
}

/** The form as a test sends it: unsaved values; a blank secret keeps the stored one. */
export function providerTestForm(f: ProviderForm, saved: AuthProvider | null): ProviderTestForm {
  return {
    client_id: f.clientId,
    client_secret: f.clientSecret,
    issuer_url: f.issuerUrl,
    scopes: f.scopes,
    extra_config: withNetworkPolicy(saved?.extra_config, f.allowLocal, f.caCertPath),
  };
}

/** The server clears a stored secret when the destination moves with no new secret: say it before the save. */
export function secretWillClear(f: ProviderForm, saved: AuthProvider | null): boolean {
  return saved !== null && savingClearsTheSecret(saved, { issuerUrl: f.issuerUrl, allowLocal: f.allowLocal, caCertPath: f.caCertPath }, f.clientSecret);
}

/** The server refuses an http:// or private issuer (security.rs UrlValidationError); the provider form has the switch that allows it. */
const NEEDS_LOCAL = /URL scheme '[^']*' is not allowed|forbidden range|a name we won't trust/;

/** The reason of a failed test, with a pointer to the switch when the server refused the address itself. */
export function testFailureReason(error: string): string {
  const hint = 'To use an http:// or private address, turn on Allow http:// and private addresses in this form';
  return `${fieldSentence(error)}${NEEDS_LOCAL.test(error) ? `. ${hint}` : ''}`;
}

export function testResultText(r: { success: boolean; issuer?: string; error?: string }): string {
  return r.success ? `Connected. Issuer: ${r.issuer ?? 'not named'}` : `The test failed: ${testFailureReason(r.error ?? 'no reason given')}`;
}

/** No other provider is enabled: after this, no one can sign in with an external account. */
function lastEnabled(p: AuthProvider, all: AuthProvider[]): boolean {
  return p.enabled && !all.some((o) => o.id !== p.id && o.enabled);
}
const NO_EXTERNAL = 'No other provider is enabled, so no one can sign in with an external account after this';

/** Disable: new sign-ins stop; open sessions stay, but the groups of its mapping rules end at once. */
export function disableProviderText(p: AuthProvider, all: AuthProvider[]): string {
  const out = [`No one can sign in with ${providerLabel(p)} until it is enabled again. Sessions that are open now stay, but the groups that its mapping rules give end at once`];
  if (lastEnabled(p, all)) out.push(NO_EXTERNAL);
  return sentenceText(out.join('. '));
}

/** Delete: the server ends the sessions that signed in through it; its rules and links go with it (ON DELETE CASCADE, `cascadeSentences`); the users stay. */
export function deleteProviderText(p: AuthProvider, all: AuthProvider[], cascade: readonly string[]): string {
  const out = [`No one can sign in with ${providerLabel(p)} after this, and the sessions that signed in through it end at once`, ...cascade];
  if (lastEnabled(p, all)) out.push(NO_EXTERNAL);
  return sentenceText(out.join('. '));
}

export type MatchType = 'email_glob' | 'email_domain' | 'email_exact' | 'email_regex' | 'claim_value';

export const MATCH_TYPES: Array<{ value: MatchType; label: string }> = [
  { value: 'email_glob', label: 'Email pattern' },
  { value: 'email_domain', label: 'Email domain' },
  { value: 'email_exact', label: 'Exact email' },
  { value: 'email_regex', label: 'Email regular expression' },
  { value: 'claim_value', label: 'Claim value' },
];

export function matchPlaceholder(t: string): string {
  return { email_glob: '*@company.com', email_domain: 'company.com', email_exact: 'alice@company.com', email_regex: '.*@company\\.com' }[t] ?? 'value';
}

const matchLabel = (t: string) => MATCH_TYPES.find((m) => m.value === t)?.label ?? t;
const groupName = (id: number, groups: IamGroup[]) => groups.find((g) => g.id === id)?.name ?? `group #${id}`;
const providerName = (id: number | null, providers: AuthProvider[]) => {
  if (id === null) return 'All providers';
  const p = providers.find((x) => x.id === id);
  return p ? providerLabel(p) : `provider #${id}`;
};

/** What a rule matches, in words, for a dialog subject: email domain is x.io. */
export function ruleSubject(r: Pick<MappingRule, 'match_type' | 'match_field' | 'match_value'>): string {
  const value = r.match_value;
  switch (r.match_type) {
    case 'email_domain':
      return `email domain is ${value}`;
    case 'email_exact':
      return `email is ${value}`;
    case 'email_glob':
      return `email matches ${value}`;
    case 'email_regex':
      return `email matches the expression ${value}`;
    case 'claim_value':
      return `claim ${r.match_field} is ${value}`;
    default:
      return `${r.match_type} ${value}`;
  }
}

/** A rule as a row: what it matches, then the group it gives and the providers it is for. */
export function ruleRow(r: MappingRule, groups: IamGroup[], providers: AuthProvider[]): { title: string; subtitle: string } {
  const field = r.match_type === 'claim_value' ? ` ${r.match_field} =` : '';
  return {
    title: `${matchLabel(r.match_type)}${field} ${r.match_value}`,
    subtitle: `Group ${groupName(r.group_id, groups)} · ${providerName(r.provider_id, providers)}`,
  };
}

const letsUnmatchedIn = (p: AuthProvider) => !p.extra_config_refused && p.extra_config?.provision_unmapped === true;
const listNames = (ps: AuthProvider[]) => ps.map(providerLabel).join(', ');

/** Delete: a rule gates only a first sign-in, and rules only add groups (a returning person skips the check, and a sync never removes a group). */
export function deleteRuleText(r: MappingRule, groups: IamGroup[], providers: AuthProvider[]): string {
  const g = groupName(r.group_id, groups);
  const scope = r.provider_id === null ? providers : providers.filter((p) => p.id === r.provider_id);
  const open = scope.filter(letsUnmatchedIn);
  const lets = open.length === 1 ? 'lets' : 'let';
  const first =
    open.length > 0 && open.length === scope.length
      ? `New people still sign in with ${listNames(open)}, which ${lets} in people that no rule matches. They do not get the group ${g}`
      : open.length > 0
        ? `New people who match only this rule cannot sign in for the first time, except with ${listNames(open)}, which ${lets} in people that no rule matches. They do not get the group ${g}`
        : `New people who match only this rule cannot sign in for the first time. No new sign-in gets the group ${g}`;
  return `${first}. People who signed in before keep signing in. Each person that this rule matched loses the group ${g} now, unless another rule gives it or an admin added them to it. To end a sign-in, disable the user on the Users page`;
}

export interface RuleForm {
  matchType: MatchType;
  matchField: string;
  matchValue: string;
  /** The group id as text ('' = none chosen). */
  groupId: string;
  /** The provider id as text ('' = all providers). */
  providerId: string;
}

/** A new rule starts with no group: the admin chooses one (the first group in the list may be an admin group). */
export function ruleFormOf(r: MappingRule | null): RuleForm {
  return {
    matchType: (r?.match_type as MatchType) ?? 'email_glob',
    matchField: r?.match_field ?? 'email',
    matchValue: r?.match_value ?? '',
    groupId: r ? String(r.group_id) : '',
    providerId: r?.provider_id == null ? '' : String(r.provider_id),
  };
}

/** The longest email regular expression, in characters: `MAX_EMAIL_REGEX_CHARS` in `iam/external_auth/mapping.rs`. */
export const MAX_EMAIL_REGEX_CHARS = 256;

/** Why a rule value cannot be saved, or null (both interfaces). */
export function ruleValueError(matchType: string, value: string): string | null {
  if (value.trim() === '') return 'Enter what the rule matches';
  if (matchType === 'email_regex' && [...value].length > MAX_EMAIL_REGEX_CHARS) return `The expression can have at most ${MAX_EMAIL_REGEX_CHARS} characters`;
  return null;
}

export function ruleErrors(f: RuleForm): Partial<Record<'matchField' | 'matchValue' | 'groupId', string>> {
  const out: Partial<Record<'matchField' | 'matchValue' | 'groupId', string>> = {};
  if (f.matchType === 'claim_value' && f.matchField.trim() === '') out.matchField = 'Enter the claim name';
  const value = ruleValueError(f.matchType, f.matchValue);
  if (value) out.matchValue = value;
  if (f.groupId === '') out.groupId = 'Choose a group';
  return out;
}

/** The create body and the update patch (the priority stays as stored). */
export function ruleRequest(f: RuleForm) {
  return {
    match_type: f.matchType,
    match_field: f.matchType === 'claim_value' ? f.matchField.trim() : 'email',
    match_value: f.matchValue.trim(),
    group_id: Number(f.groupId),
    provider_id: f.providerId === '' ? null : Number(f.providerId),
  };
}

/** The rule that an Edit saves: `from` with the fields the form changed (the merge row of the dialog). */
export function ruleRowOf(f: RuleForm, from: MappingRule): MappingRule {
  const [now, was] = [ruleRequest(f), ruleRequest(ruleFormOf(from))];
  const changed = Object.entries(now).filter(([k, v]) => JSON.stringify(v) !== JSON.stringify(was[k as keyof typeof was]));
  return { ...from, ...Object.fromEntries(changed) };
}

/** The Preview result in words. Preview checks the email rules only, so a claim rule is named as not checked. */
export function previewText(groups: string[], rules: readonly Pick<MappingRule, 'match_type'>[]): string {
  const text = groups.length === 0 ? 'No email rule matches this address' : `This address gets ${groups.length === 1 ? 'the group' : 'the groups'} ${groups.join(', ')}`;
  return rules.some((r) => r.match_type === 'claim_value') ? `${text}. Claim rules are not checked here` : text;
}

/** A sign-in as a row: who, then the provider and the last sign-in day. */
export function identityRow(i: ExternalIdentity, providers: AuthProvider[]): { title: string; subtitle: string } {
  const p = providers.find((x) => x.id === i.provider_id);
  const when = i.last_login ? ` · Last sign-in ${formatDate(`${i.last_login}Z`)}` : '';
  return { title: i.email || i.external_sub, subtitle: `With ${p ? providerLabel(p) : 'a deleted provider'}${when}` };
}

export const PROVIDER_MERGE: MergeOptions = {
  derived: ['extra_config_refused', 'sign_in_blocked'],
  isSecret: (path) => path === 'client_secret',
  labels: PROVIDER_LABELS,
};

/** The form of Edit Provider: a typed client secret stays typed after a rebase. A new provider has no row (`{}`). */
export const PROVIDER_FORM: RowForm<AuthProvider, ProviderForm> = {
  formOf: (row, prev) => ({ ...providerFormOf(row), ...(prev ? { clientSecret: prev.clientSecret } : {}) }),
  rowOf: (form, from) => (from ? providerRowOf(form, from) : ({} as AuthProvider)),
  merge: PROVIDER_MERGE,
};

/** The form of Edit Rule of a mapping rule. A new rule has no row (`{}`). */
export const RULE_FORM: RowForm<MappingRule, RuleForm> = {
  formOf: (row) => ruleFormOf(row),
  rowOf: (form, from) => (from ? ruleRowOf(form, from) : ({} as MappingRule)),
};
