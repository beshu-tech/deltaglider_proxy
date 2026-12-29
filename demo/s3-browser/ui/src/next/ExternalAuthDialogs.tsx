import { useState } from 'react';
import { testAuthProvider, type AuthProvider, type IamGroup, type MappingRule } from '../adminApi';
import { isSessionExpired } from '../errorHandling';
import { serverConfigNameText } from '../configName';
import { NOT_A_REGEX } from '../plainError';
import { ActionDialog } from '../kit/ActionDialog';
import { BoxedGroup, Breakable, CheckRow, EntryRow, PropertyRow, SelectRow } from '../kit/BoxedList';
import { Button, IconButton } from '../kit/Button';
import { StatusText } from '../kit/Status';
import { useTouched } from '../kit/useTouched';
import { DialogStatus, MergeParts } from './DialogParts';
import { useSubmit } from './rowDialog';
import { useEditTicks } from './rowTicks';
import type { EditBase, Tick } from './settingWrite';
import { failureSentence } from './errorText';
import { fieldSentence } from './usersView';
import {
  droppedSettings,
  MATCH_TYPES,
  matchPlaceholder,
  providerErrors,
  providerFormOf,
  providerRowOf,
  providerTestForm,
  ruleErrors,
  ruleFormOf,
  ruleRowOf,
  secretWillClear,
  testResultText,
  type ProviderForm,
  type RuleForm,
  PROVIDER_MERGE,
} from './externalAuthView';
import { useCopy } from './useObjectActions';

/** The sentence of a failed dialog write, or null after a session expiry (the app signs in again). */
function dialogError(e: unknown, fallback: string, onSessionExpired: () => void): string | null {
  if (!isSessionExpired(e)) return failureSentence(e, fallback);
  onSessionExpired();
  return null;
}

type ProviderField = 'name' | 'issuerUrl' | 'clientId';

/** How a provider merges: the client secret is a secret, a mask on both sides. */
/**
 * Add Provider and Edit Provider: one OIDC provider. The stored client
 * secret is never shown; an empty field keeps it. Test Connection tries
 * the values in the form and saves nothing.
 */
export function ProviderDialog({ edit, callbackUrl, save, reread, onClose, onSessionExpired }: {
  /** What Edit merges onto (the read it opened with and the latest read); null: a new provider. */
  edit: EditBase<AuthProvider, string | null> | null;
  callbackUrl: string;
  /** `draft`: the provider that Edit saves (null for a new one); `ticks`: the fields whose value of yours replaces the other admin's. */
  save: (form: ProviderForm, draft: AuthProvider | null, ticks: readonly Tick[]) => Promise<void>;
  /** Reads the stored provider again after a failed read; answers the sentence to show. */
  reread: (draft: AuthProvider) => Promise<string | null>;
  onClose: () => void;
  onSessionExpired: () => void;
}) {
  const copy = useCopy();
  // The latest base; with no fresh read, the provider the dialog opened with (Save waits).
  const saved = edit ? (edit.base?.row ?? edit.origin.row) : null;
  const [form, setForm] = useState<ProviderForm>(() => providerFormOf(edit?.from ?? null));
  const { touch, shown } = useTouched<ProviderField>();
  const run = useSubmit();
  const busy = run.busy;
  const [error, setError] = useState<string | null>(null);
  const [testing, setTesting] = useState(false);
  const [tested, setTested] = useState<{ ok: boolean; text: string } | null>(null);
  // The server refused the name: its sentence stands at the name field until the name changes.
  const [refusedName, setRefusedName] = useState<string | null>(null);
  const errors = providerErrors(form);
  const valid = Object.keys(errors).length === 0;
  const draft = edit ? providerRowOf(form, edit.from) : null;
  // After a rebase the form shows what the save writes; a typed secret stays typed.
  const ticks = useEditTicks(edit, draft ?? ({} as AuthProvider), PROVIDER_MERGE, (row) => setForm((f) => ({ ...providerFormOf(row), clientSecret: f.clientSecret })));
  const set = <K extends keyof ProviderForm>(k: K) => (value: ProviderForm[K]) => {
    setForm((f) => ({ ...f, [k]: value }));
    if (k === 'name' || k === 'issuerUrl' || k === 'clientId') touch(k as ProviderField);
    if (k === 'name') setRefusedName(null);
    setError(null);
    setTested(null);
  };
  const submit = async () => {
    if (!valid) return;
    setError(null);
    await run.submit(
      () => save(form, draft, ticks.ticks),
      (e) => {
        const text = dialogError(e, 'The proxy did not save the provider', onSessionExpired);
        const nameText = serverConfigNameText('authentication provider', text);
        if (nameText) setRefusedName(fieldSentence(nameText));
        else setError(text);
      },
    );
  };
  const test = async () => {
    touch('issuerUrl');
    touch('clientId');
    if (errors.issuerUrl || errors.clientId || testing) return;
    setTesting(true);
    setTested(null);
    try {
      const r = await testAuthProvider(saved?.id ?? null, providerTestForm(form, saved));
      setTested({ ok: r.success, text: testResultText(r) });
    } catch (e) {
      const text = dialogError(e, 'The proxy did not run the test', onSessionExpired);
      if (text) setTested({ ok: false, text });
    } finally {
      setTesting(false);
    }
  };
  const clears = secretWillClear(form, saved);
  const bad = (text: string | undefined) => (text ? <StatusText tone="bad">{text}</StatusText> : undefined);
  const secretHelp = clears ? (
    <StatusText tone="warn">Saving this change clears the stored client secret. Type the client secret again to keep the sign-in working</StatusText>
  ) : saved ? (
    'Leave the client secret empty to keep the stored one'
  ) : undefined;
  return (
    <ActionDialog
      title={saved ? `Edit Provider ${saved.name}` : 'Add Provider'}
      onEscape={onClose}
      cancel={{ label: 'Cancel', onPress: onClose }}
      action={{ label: saved ? 'Save' : 'Add Provider', onPress: () => void submit(), isDisabled: !valid || ticks.waits, isPending: busy }}
    >
      {saved?.extra_config_refused ? (
        <div className="next-dialog-note">
          <StatusText tone="warn">
            {`The stored settings are refused, so no one can sign in with this provider: ${saved.extra_config_refused}. Saving keeps the known settings and drops these keys: ${droppedSettings(saved).join(', ') || 'none'}`}
          </StatusText>
        </div>
      ) : saved?.sign_in_blocked && (
        <div className="next-dialog-note">
          <StatusText tone="warn">{`No one can sign in with this provider: ${saved.sign_in_blocked}`}</StatusText>
        </div>
      )}
      <BoxedGroup>
        <EntryRow label="Display Name" help="The sign-in page shows the display name on its button" autoFocus value={form.displayName} onChange={set('displayName')} placeholder="Google Workspace" />
        <EntryRow label="Provider Name" help={bad(shown('name', errors.name) ?? refusedName ?? undefined)} mono isRequired value={form.name} onChange={set('name')} onBlur={() => touch('name')} placeholder="google-corp" isInvalid={Boolean(shown('name', errors.name) ?? refusedName)} />
        <EntryRow label="Issuer URL" help={bad(shown('issuerUrl', errors.issuerUrl))} mono isRequired placeholder="https://accounts.google.com" value={form.issuerUrl} onChange={set('issuerUrl')} onBlur={() => touch('issuerUrl')} isInvalid={Boolean(shown('issuerUrl', errors.issuerUrl))} />
        <EntryRow label="Client ID" help={bad(shown('clientId', errors.clientId))} mono isRequired value={form.clientId} onChange={set('clientId')} onBlur={() => touch('clientId')} placeholder="123456.apps.googleusercontent.com" isInvalid={Boolean(shown('clientId', errors.clientId))} />
        <EntryRow
          label="Client Secret"
          help={secretHelp}
          mono
          password={{ showLabel: 'Show Client Secret', hideLabel: 'Hide Client Secret' }}
          value={form.clientSecret}
          onChange={set('clientSecret')}
          placeholder={saved ? 'Unchanged' : undefined}
        />
        <EntryRow label="Scopes" mono value={form.scopes} onChange={set('scopes')} />
        {!saved && <CheckRow title="Enabled" subtitle="The sign-in page shows its button" isSelected={form.enabled} onChange={set('enabled')} />}
      </BoxedGroup>
      <BoxedGroup title="Callback URL" caption="Register this URL with your identity provider">
        <PropertyRow
          label="Callback URL"
          mono
          below={<Breakable raw text={callbackUrl} />}
          action={<IconButton label="Copy Callback URL" icon="copy" onPress={() => void copy(callbackUrl, 'Callback URL copied')} />}
        />
      </BoxedGroup>
      <BoxedGroup title="Network" caption="A CA certificate file is optional: a PEM file on the proxy host, for an identity provider whose certificate a private CA signs. The proxy trusts it in addition to the public roots">
        <CheckRow
          title="Allow http:// and private addresses"
          subtitle="Only for an identity provider on your own network: the proxy then sends requests to any address that the issuer names, so a wrong issuer URL can reach internal services. Cloud metadata addresses stay refused"
          isSelected={form.allowLocal}
          onChange={set('allowLocal')}
        />
        <EntryRow label="CA Certificate File" mono value={form.caCertPath} onChange={set('caCertPath')} placeholder="/etc/deltaglider/idp-ca.pem" />
      </BoxedGroup>
      <div className="next-dialog-note next-test-line">
        <Button onPress={() => void test()} isPending={testing}>{testing ? 'Testing…' : 'Test Connection'}</Button>
        <span role="status">{tested && <StatusText tone={tested.ok ? 'ok' : 'bad'}>{tested.text}</StatusText>}</span>
      </div>
      {draft && <MergeParts ticks={ticks} reread={() => reread(draft)} onText={setError} />}
      <DialogStatus busy={busy} busyText="Saving the provider…" error={error} />
    </ActionDialog>
  );
}

type RuleField = 'matchField' | 'matchValue' | 'groupId';

/** Add Rule and Edit Rule: who may sign in, and the group a match gets. */
export function RuleDialog({ edit, groups, providers, save, reread, onClose, onSessionExpired }: {
  /** What Edit merges onto (the read it opened with and the latest read); null: a new rule. */
  edit: EditBase<MappingRule, string | null> | null;
  groups: IamGroup[];
  providers: AuthProvider[];
  /** `draft`: the rule that Edit saves (null for a new one); `ticks`: the fields whose value of yours replaces the other admin's. */
  save: (form: RuleForm, draft: MappingRule | null, ticks: readonly Tick[]) => Promise<void>;
  /** Reads the stored rule again after a failed read; answers the sentence to show. */
  reread: (draft: MappingRule) => Promise<string | null>;
  onClose: () => void;
  onSessionExpired: () => void;
}) {
  const held = edit ? (edit.base?.row ?? edit.origin.row) : null;
  const [form, setForm] = useState<RuleForm>(() => ruleFormOf(edit?.from ?? null, groups));
  const { touch, shown } = useTouched<RuleField>();
  const run = useSubmit();
  const busy = run.busy;
  const [error, setError] = useState<string | null>(null);
  // The server refused the expression: its sentence stands at the Value field until the value or the match type changes.
  const [refusedValue, setRefusedValue] = useState<string | null>(null);
  const errors = ruleErrors(form);
  const valid = Object.keys(errors).length === 0;
  const draft = edit ? ruleRowOf(form, edit.from, groups) : null;
  const ticks = useEditTicks(edit, draft ?? ({} as MappingRule), {}, (row) => setForm(ruleFormOf(row, groups)));
  const set = <K extends keyof RuleForm>(k: K) => (value: RuleForm[K]) => {
    setForm((f) => ({ ...f, [k]: value }));
    if (k !== 'matchType' && k !== 'providerId') touch(k as RuleField);
    if (k === 'matchType' || k === 'matchValue') setRefusedValue(null);
    setError(null);
  };
  const submit = async () => {
    if (!valid) return;
    setError(null);
    await run.submit(() => save(form, draft, ticks.ticks), (e) => {
      const text = dialogError(e, 'The proxy did not save the rule', onSessionExpired);
      if (text === fieldSentence(NOT_A_REGEX)) setRefusedValue(text);
      else setError(text);
    });
  };
  const bad = (text: string | undefined) => (text ? <StatusText tone="bad">{text}</StatusText> : undefined);
  const claim = form.matchType === 'claim_value';
  return (
    <ActionDialog
      title={held ? 'Edit Rule' : 'Add Rule'}
      onEscape={onClose}
      cancel={{ label: 'Cancel', onPress: onClose }}
      action={{ label: held ? 'Save Rule' : 'Add Rule', onPress: () => void submit(), isDisabled: !valid || ticks.waits, isPending: busy }}
    >
      <BoxedGroup intro="A person who matches may sign in and gets the group">
        <SelectRow title="Match" value={form.matchType} onChange={set('matchType')} options={MATCH_TYPES} autoFocus />
        {claim && <EntryRow label="Claim Name" help={bad(shown('matchField', errors.matchField))} mono isRequired value={form.matchField} onChange={set('matchField')} onBlur={() => touch('matchField')} isInvalid={Boolean(shown('matchField', errors.matchField))} />}
        <EntryRow label="Value" help={bad(shown('matchValue', errors.matchValue) ?? refusedValue ?? undefined) ?? (form.matchType === 'email_regex' ? 'The expression must match the whole address' : undefined)} mono isRequired value={form.matchValue} onChange={set('matchValue')} onBlur={() => touch('matchValue')} placeholder={matchPlaceholder(form.matchType)} isInvalid={Boolean(shown('matchValue', errors.matchValue) ?? refusedValue)} />
        <SelectRow title="Group" subtitle={bad(shown('groupId', errors.groupId))} value={form.groupId} onChange={set('groupId')} options={groups.map((g) => ({ value: String(g.id), label: g.name }))} />
        <SelectRow title="Provider" value={form.providerId} onChange={set('providerId')} options={[{ value: '', label: 'All providers' }, ...providers.map((p) => ({ value: String(p.id), label: p.display_name || p.name }))]} />
      </BoxedGroup>
      {draft && <MergeParts ticks={ticks} reread={() => reread(draft)} onText={setError} />}
      <DialogStatus busy={busy} busyText="Saving the rule…" error={error} />
    </ActionDialog>
  );
}
