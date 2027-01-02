import { describe, expect, test } from 'vitest';
import { citeProblems, fact } from '../test/serverFacts';
import { cascadeOf, cascadeSentences } from '../next/deleteCascade';
import type { AuthProvider, ExternalIdentity, IamGroup, MappingRule } from '../adminApi';
import {
  createProviderRequest,
  deleteProviderText,
  droppedSettings,
  deleteRuleText,
  disableProviderText,
  identityRow,
  previewText,
  providerErrors,
  providerFormOf,
  providerSubtitle,
  providerTestForm,
  ruleErrors,
  ruleFormOf,
  ruleRequest,
  ruleRow,
  ruleSubject,
  secretWillClear,
  testResultText,
  updateProviderPatch,
} from '../next/externalAuthView';

/** What the Delete Rule dialogs of both interfaces claim about sign-in (R32-3); the server code is the proof. */
const SIGN_IN_FACTS = {
  returning: fact('a person with a linked identity signs in with no rule check, and the groups of rules come from the rules at each load, so a deleted rule removes its group and no person', ['api/admin/external_auth.rs', 'Ok(Some(ext_id)) => {'], ['config_db/mapped.rs', 'fn mapped_groups_for('], ['config_db/auth_providers.rs', '"DELETE FROM group_mapping_rules WHERE id = ?1"']),
  first: fact('a first sign-in creates a user only when a rule matches or the provider sets provision_unmapped', ['api/admin/external_auth.rs', 'fn first_login_allowed(']),
};

test('the server facts that the Delete Rule dialogs state hold', () => {
  expect(citeProblems(SIGN_IN_FACTS)).toEqual([]);
});

const provider = (over: Partial<AuthProvider> = {}): AuthProvider => ({
  id: 1, name: 'google', provider_type: 'oidc', enabled: true, priority: 0, display_name: 'Google', client_id: 'cid',
  client_secret: '****', issuer_url: 'https://accounts.google.com', scopes: 'openid email', extra_config: {}, created_at: '', updated_at: '', version: 'v1', ...over,
});
const GOOGLE = provider();
const OKTA = provider({ id: 2, name: 'okta', display_name: 'Okta' });
const rule = (over: Partial<MappingRule> = {}): MappingRule => ({ id: 7, provider_id: null, priority: 0, match_type: 'email_glob', match_field: 'email', match_value: '*@co.com', group_id: 3, created_at: '', version: 'v1', ...over });
const ENG = { id: 3, name: 'engineering' } as IamGroup;
const ident = (over: Partial<ExternalIdentity> = {}): ExternalIdentity => ({ id: 1, user_id: 9, provider_id: 1, issuer: 'https://accounts.google.com', external_sub: 'sub-1', created_at: '', ...over });

describe('provider form', () => {
  test('the stored secret is never put in the form; an edit with a blank secret leaves it out of the patch', () => {
    const f = providerFormOf(GOOGLE);
    expect(f.clientSecret).toBe('');
    expect(updateProviderPatch(f, GOOGLE)).not.toHaveProperty('client_secret');
    expect(updateProviderPatch({ ...f, clientSecret: 'new' }, GOOGLE).client_secret).toBe('new');
    // "" clears the display name on the server; absent would keep it.
    expect(updateProviderPatch({ ...f, displayName: '' }, GOOGLE).display_name).toBe('');
  });
  test('an edit sends only the fields that differ from the provider as the dialog opened it', () => {
    const f = providerFormOf(GOOGLE);
    expect(updateProviderPatch(f, GOOGLE)).toEqual({});
    expect(updateProviderPatch({ ...f, scopes: 'openid' }, GOOGLE)).toEqual({ scopes: 'openid' });
    // An issuer that another admin changed meanwhile is not sent back, so the server does not clear the secret.
    expect(updateProviderPatch({ ...f, clientId: 'cid2' }, GOOGLE)).not.toHaveProperty('issuer_url');
    expect(updateProviderPatch({ ...f, allowLocal: true }, GOOGLE)).toEqual({ extra_config: { allow_local: true } });
  });
  test('refused stored settings: the row says so, and any save sends the known keys only', () => {
    const p = provider({ extra_config: { hd: 'x', prompt: 'login' }, extra_config_refused: 'extra_config: unknown field `hd`' });
    expect(providerSubtitle(p)).toBe('OIDC · google · Enabled · Settings refused');
    const noSecret = provider({ sign_in_blocked: 'the client secret is not set' });
    expect(providerSubtitle(noSecret)).toBe('OIDC · google · Enabled · Cannot sign in: the client secret is not set');
    expect(droppedSettings(p)).toEqual(['hd']);
    expect(droppedSettings(GOOGLE)).toEqual([]);
    const f = providerFormOf(p);
    expect(updateProviderPatch({ ...f, scopes: 'openid' }, p)).toEqual({ scopes: 'openid', extra_config: { prompt: 'login' } });
    expect(providerTestForm(f, p).extra_config).toEqual({ prompt: 'login' });
  });
  test('create: an OIDC provider with the network policy in extra_config', () => {
    const req = createProviderRequest({ ...providerFormOf(null), name: 'corp', clientId: 'c', allowLocal: true, caCertPath: ' /ca.pem ' });
    expect(req).toMatchObject({ name: 'corp', provider_type: 'oidc', enabled: true, client_secret: undefined, extra_config: { allow_local: true, ca_cert_path: '/ca.pem' } });
  });
  test('errors: name, issuer URL and client ID', () => {
    expect(providerErrors({ ...providerFormOf(null), issuerUrl: 'ftp://x' })).toEqual({
      name: 'Enter a name',
      issuerUrl: 'Use an http:// or https:// URL',
      clientId: 'Enter the client ID',
    });
  });
  test('a test sends the unsaved form; a blank secret keeps the stored one', () => {
    expect(providerTestForm({ ...providerFormOf(GOOGLE), issuerUrl: 'https://new.example' }, GOOGLE)).toMatchObject({ client_secret: '', issuer_url: 'https://new.example' });
    expect(testResultText({ success: true, issuer: 'https://i' })).toBe('Connected. Issuer: https://i');
    expect(testResultText({ success: false, error: 'discovery failed.' })).toBe('The test failed: discovery failed');
  });
  test('a refused http:// or private issuer points to the switch in the same form', () => {
    const hint = 'To use an http:// or private address, turn on Allow http:// and private addresses in this form';
    for (const error of [
      "Configuration error: issuer_url: URL scheme 'http' is not allowed (use https://)",
      "issuer_url: URL host '127.0.0.1' is a literal IP in a forbidden range (loopback / link-local / private / cloud metadata)",
      "issuer_url: URL host 'localhost' resolves to a name we won't trust (e.g. 'localhost', '*.internal')",
    ]) {
      expect(testResultText({ success: false, error })).toBe(`The test failed: ${error}. ${hint}`);
    }
    expect(testResultText({ success: false, error: 'discovery failed.' })).not.toContain('Allow http://');
  });
  test('a moved issuer with no new secret clears the stored secret; a typed secret does not', () => {
    const moved = { ...providerFormOf(GOOGLE), issuerUrl: 'https://other.example' };
    expect(secretWillClear(moved, GOOGLE)).toBe(true);
    expect(secretWillClear({ ...moved, clientSecret: 's' }, GOOGLE)).toBe(false);
    expect(secretWillClear(moved, null)).toBe(false);
  });
});

describe('the words of a disable and a delete, true in each branch', () => {
  test('disable: sign-in stops, open sessions stay but lose the groups of its rules; the last enabled provider says so', () => {
    expect(disableProviderText(GOOGLE, [GOOGLE, OKTA])).toBe('No one can sign in with Google until it is enabled again. Sessions that are open now stay, but the groups that its mapping rules give end at once.');
    expect(disableProviderText(GOOGLE, [GOOGLE, { ...OKTA, enabled: false }])).toMatch(/No other provider is enabled, so no one can sign in with an external account after this\.$/);
  });
  test('delete: its sessions end, its rules and sign-in links go with it (cascade); a disabled provider is never "the last enabled"', () => {
    const cascade = cascadeOf('provider', 1, { rules: [rule({ provider_id: 1 }), rule({ id: 8, provider_id: 2 }), rule({ id: 9 })], identities: [ident(), ident({ id: 2 }), ident({ id: 3, provider_id: 2 })] });
    const text = deleteProviderText(GOOGLE, [GOOGLE, OKTA], cascadeSentences('provider', cascade!, [GOOGLE, OKTA]));
    expect(text).toMatch(/^No one can sign in with Google after this, and the sessions that signed in through it end at once\. 1 mapping rule for this provider is deleted with it: email matches \*@co\.com \(Google\)\. The sign-in links of 2 people to it are deleted: .*\. Their users stay\.$/);
    expect(deleteProviderText({ ...GOOGLE, enabled: false }, [{ ...GOOGLE, enabled: false }], [])).not.toMatch(/No other provider/);
    expect(deleteProviderText(GOOGLE, [GOOGLE], [])).toMatch(/No other provider is enabled/);
  });
});

describe('mapping rules', () => {
  test('a row names what it matches, the group and the providers', () => {
    expect(ruleRow(rule(), [ENG], [GOOGLE])).toEqual({ title: 'Email pattern *@co.com', subtitle: 'Group engineering · All providers' });
    expect(ruleRow(rule({ match_type: 'claim_value', match_field: 'hd', match_value: 'co.com', provider_id: 1 }), [], [GOOGLE])).toEqual({ title: 'Claim value hd = co.com', subtitle: 'Group group #3 · Google' });
  });
  test('R32-8: the subject of a rule dialog is a readable phrase for every match type', () => {
    expect(ruleSubject(rule({ match_type: 'email_domain', match_value: 'x.io' }))).toBe('email domain is x.io');
    expect(ruleSubject(rule({ match_type: 'email_exact', match_value: 'a@x.io' }))).toBe('email is a@x.io');
    expect(ruleSubject(rule({ match_type: 'email_glob', match_value: '*@x.io' }))).toBe('email matches *@x.io');
    expect(ruleSubject(rule({ match_type: 'email_regex', match_value: '.*@x\\.io' }))).toBe('email matches the expression .*@x\\.io');
    expect(ruleSubject(rule({ match_type: 'claim_value', match_field: 'hd', match_value: 'x.io' }))).toBe('claim hd is x.io');
  });
  test('delete: the rule gates only a first sign-in, so people who signed in before keep signing in and lose the group', () => {
    const text = deleteRuleText(rule(), [ENG], [GOOGLE, OKTA]);
    expect(text).toMatch(/^New people who match only this rule cannot sign in for the first time/);
    expect(text).toMatch(/People who signed in before keep signing in\. Each person that this rule matched loses the group engineering now, unless another rule gives it or an admin added them to it\. To end a sign-in, disable the user on the Users page/);
    expect(text).not.toMatch(/can no longer sign in/);
  });
  test('delete: a provider that lets unmatched people in is named, because its new people still sign in', () => {
    const open = provider({ id: 2, name: 'okta', display_name: 'Okta', extra_config: { provision_unmapped: true } });
    expect(deleteRuleText(rule(), [ENG], [GOOGLE, open])).toMatch(/^New people who match only this rule cannot sign in for the first time, except with Okta, which lets in people that no rule matches\. They do not get the group engineering/);
    expect(deleteRuleText(rule({ provider_id: 2 }), [ENG], [GOOGLE, open])).toMatch(/^New people still sign in with Okta, which lets in people that no rule matches\. They do not get the group engineering/);
    expect(deleteRuleText(rule({ provider_id: 1 }), [ENG], [GOOGLE, open])).toMatch(/^New people who match only this rule cannot sign in for the first time\./);
    // Refused stored settings let no one in.
    const refused = { ...open, extra_config_refused: 'extra_config: unknown field `hd`' };
    expect(deleteRuleText(rule({ provider_id: 2 }), [ENG], [GOOGLE, refused])).toMatch(/^New people who match only this rule cannot sign in for the first time\./);
  });
  test('the form: errors, and a request with null for all providers and email as the field of an email rule', () => {
    const f = { ...ruleFormOf(null), groupId: '3' };
    expect(ruleErrors({ ...f, matchType: 'claim_value', matchField: ' ' })).toEqual({ matchField: 'Enter the claim name', matchValue: 'Enter what the rule matches' });
    expect(ruleErrors(ruleFormOf(null))).toMatchObject({ groupId: 'Choose a group' });
    expect(ruleRequest({ ...f, matchValue: ' *@x.com ', matchField: 'ignored' })).toEqual({ match_type: 'email_glob', match_field: 'email', match_value: '*@x.com', group_id: 3, provider_id: null });
    expect(ruleRequest({ ...f, matchValue: 'v', providerId: '2' }).provider_id).toBe(2);
  });
});

test('a rule value: a claim rule needs a name and a value, and an expression has the server limit of 256 characters', () => {
  const f = { matchType: 'email_regex' as const, matchField: 'email', matchValue: '', groupId: '3', providerId: '' };
  expect(ruleErrors({ ...f, matchValue: 'a'.repeat(256) })).toEqual({});
  expect(ruleErrors({ ...f, matchValue: 'a'.repeat(257) })).toEqual({ matchValue: 'The expression can have at most 256 characters' });
  expect(ruleErrors({ ...f, matchType: 'email_glob', matchValue: 'a'.repeat(300) })).toEqual({});
  expect(ruleErrors({ ...f, matchType: 'claim_value', matchField: 'role', matchValue: ' ' })).toEqual({ matchValue: 'Enter what the rule matches' });
});

test('R63-6 Preview says that it does not check claim rules when there is one', () => {
  expect(previewText([], [rule({ match_type: 'claim_value', match_field: 'role', match_value: 'ops' })])).toBe('No email rule matches this address. Claim rules are not checked here');
  expect(previewText(['a'], [rule(), rule({ match_type: 'claim_value' })])).toBe('This address gets the group a. Claim rules are not checked here');
  expect(previewText([], [rule()])).toBe('No email rule matches this address');
});

test('preview and sign-in rows in words', () => {
  expect(previewText([], [])).toBe('No email rule matches this address');
  expect(previewText(['a', 'b'], [])).toBe('This address gets the groups a, b');
  expect(identityRow(ident({ email: 'a@co.com' }), [GOOGLE]).subtitle).toBe('With Google');
  expect(identityRow(ident({ provider_id: 5 }), [GOOGLE])).toEqual({ title: 'sub-1', subtitle: 'With a deleted provider' });
});
