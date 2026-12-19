import { useId, useState } from 'react';
import { testAuthProvider, type AuthProvider, type IamGroup, type MappingRule } from '../adminApi';
import { isSessionExpired } from '../errorHandling';
import { ActionDialog } from '../kit/ActionDialog';
import { BoxedGroup, Breakable, CheckRow, EntryRow, PropertyRow, SelectRow } from '../kit/BoxedList';
import { Button, IconButton } from '../kit/Button';
import { StatusText } from '../kit/Status';
import { useTouched } from '../kit/useTouched';
import { DialogStatus } from './DialogParts';
import { failureText } from './errorText';
import {
  MATCH_TYPES,
  matchPlaceholder,
  providerErrors,
  providerFormOf,
  providerTestForm,
  ruleErrors,
  ruleFormOf,
  secretWillClear,
  testResultText,
  type ProviderForm,
  type RuleForm,
} from './externalAuthView';
import { useCopy } from './useObjectActions';
import { fieldSentence } from './usersView';

/** The sentence of a failed dialog write, or null after a session expiry (the app signs in again). */
function dialogError(e: unknown, fallback: string, onSessionExpired: () => void): string | null {
  if (!isSessionExpired(e)) return fieldSentence(failureText(e, fallback));
  onSessionExpired();
  return null;
}

type ProviderField = 'name' | 'issuerUrl' | 'clientId';

/**
 * Add Provider and Edit Provider: one OIDC provider. The stored client
 * secret is never shown; an empty field keeps it. Test Connection tries
 * the values in the form and saves nothing.
 */
export function ProviderDialog({ saved, callbackUrl, save, onClose, onSessionExpired }: {
  /** Null: a new provider. */
  saved: AuthProvider | null;
  callbackUrl: string;
  save: (form: ProviderForm) => Promise<void>;
  onClose: () => void;
  onSessionExpired: () => void;
}) {
  const note = useId();
  const copy = useCopy();
  const [form, setForm] = useState<ProviderForm>(() => providerFormOf(saved));
  const { touch, shown } = useTouched<ProviderField>();
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [testing, setTesting] = useState(false);
  const [tested, setTested] = useState<{ ok: boolean; text: string } | null>(null);
  const errors = providerErrors(form);
  const valid = Object.keys(errors).length === 0;
  const set = <K extends keyof ProviderForm>(k: K) => (value: ProviderForm[K]) => {
    setForm((f) => ({ ...f, [k]: value }));
    if (k === 'name' || k === 'issuerUrl' || k === 'clientId') touch(k as ProviderField);
    setError(null);
    setTested(null);
  };
  const submit = async () => {
    if (!valid || busy) return;
    setBusy(true);
    setError(null);
    try {
      await save(form);
    } catch (e) {
      setError(dialogError(e, 'The proxy did not save the provider', onSessionExpired));
      setBusy(false);
    }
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
  const fieldError = shown('name', errors.name) ?? shown('issuerUrl', errors.issuerUrl) ?? shown('clientId', errors.clientId);
  const caption = fieldError ? (
    <StatusText tone="bad">{fieldError}</StatusText>
  ) : clears ? (
    <StatusText tone="warn">Saving this change clears the stored client secret. Type the client secret again to keep the sign-in working</StatusText>
  ) : saved ? (
    'Leave the client secret empty to keep the stored one'
  ) : (
    'The sign-in page shows the display name on its button'
  );
  return (
    <ActionDialog
      title={saved ? `Edit Provider ${saved.name}` : 'Add Provider'}
      onEscape={onClose}
      cancel={{ label: 'Cancel', onPress: onClose }}
      action={{ label: saved ? 'Save' : 'Add Provider', onPress: () => void submit(), isDisabled: !valid, isPending: busy }}
    >
      <BoxedGroup captionId={note} caption={caption}>
        <EntryRow label="Display Name" autoFocus value={form.displayName} onChange={set('displayName')} placeholder="Google Workspace" />
        <EntryRow label="Provider Name" mono isRequired value={form.name} onChange={set('name')} onBlur={() => touch('name')} placeholder="google-corp" describedBy={note} isInvalid={Boolean(shown('name', errors.name))} />
        <EntryRow label="Issuer URL" mono isRequired placeholder="https://accounts.google.com" value={form.issuerUrl} onChange={set('issuerUrl')} onBlur={() => touch('issuerUrl')} describedBy={note} isInvalid={Boolean(shown('issuerUrl', errors.issuerUrl))} />
        <EntryRow label="Client ID" mono isRequired value={form.clientId} onChange={set('clientId')} onBlur={() => touch('clientId')} placeholder="123456.apps.googleusercontent.com" describedBy={note} isInvalid={Boolean(shown('clientId', errors.clientId))} />
        <EntryRow
          label="Client Secret"
          mono
          password={{ showLabel: 'Show Client Secret', hideLabel: 'Hide Client Secret' }}
          value={form.clientSecret}
          onChange={set('clientSecret')}
          placeholder={saved ? 'Unchanged' : undefined}
          describedBy={note}
        />
        <EntryRow label="Scopes" mono value={form.scopes} onChange={set('scopes')} />
        {!saved && <CheckRow title="Enabled" subtitle="The sign-in page shows its button" isSelected={form.enabled} onChange={set('enabled')} />}
      </BoxedGroup>
      <BoxedGroup title="Callback URL" caption="Register this URL with your identity provider">
        <PropertyRow
          label="Callback URL"
          mono
          below={<Breakable text={callbackUrl} />}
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
      <DialogStatus busy={busy} busyText="Saving the provider…" error={error} />
    </ActionDialog>
  );
}

type RuleField = 'matchField' | 'matchValue' | 'groupId';

/** Add Rule and Edit Rule: who may sign in, and the group a match gets. */
export function RuleDialog({ held, groups, providers, save, onClose, onSessionExpired }: {
  /** The rule as it was when the dialog opened; null: a new rule. */
  held: MappingRule | null;
  groups: IamGroup[];
  providers: AuthProvider[];
  save: (form: RuleForm) => Promise<void>;
  onClose: () => void;
  onSessionExpired: () => void;
}) {
  const note = useId();
  const [form, setForm] = useState<RuleForm>(() => ruleFormOf(held, groups));
  const { touch, shown } = useTouched<RuleField>();
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const errors = ruleErrors(form);
  const valid = Object.keys(errors).length === 0;
  const set = <K extends keyof RuleForm>(k: K) => (value: RuleForm[K]) => {
    setForm((f) => ({ ...f, [k]: value }));
    if (k !== 'matchType' && k !== 'providerId') touch(k as RuleField);
    setError(null);
  };
  const submit = async () => {
    if (!valid || busy) return;
    setBusy(true);
    setError(null);
    try {
      await save(form);
    } catch (e) {
      setError(dialogError(e, 'The proxy did not save the rule', onSessionExpired));
      setBusy(false);
    }
  };
  const fieldError = shown('matchField', errors.matchField) ?? shown('matchValue', errors.matchValue) ?? shown('groupId', errors.groupId);
  const claim = form.matchType === 'claim_value';
  return (
    <ActionDialog
      title={held ? 'Edit Rule' : 'Add Rule'}
      onEscape={onClose}
      cancel={{ label: 'Cancel', onPress: onClose }}
      action={{ label: held ? 'Save Rule' : 'Add Rule', onPress: () => void submit(), isDisabled: !valid, isPending: busy }}
    >
      <BoxedGroup
        captionId={note}
        caption={fieldError ? <StatusText tone="bad">{fieldError}</StatusText> : form.matchType === 'email_regex' ? 'The expression must match the whole address' : 'A person who matches may sign in and gets the group'}
      >
        <SelectRow title="Match" value={form.matchType} onChange={set('matchType')} options={MATCH_TYPES} autoFocus />
        {claim && <EntryRow label="Claim Name" mono isRequired value={form.matchField} onChange={set('matchField')} onBlur={() => touch('matchField')} describedBy={note} isInvalid={Boolean(shown('matchField', errors.matchField))} />}
        <EntryRow label="Value" mono isRequired value={form.matchValue} onChange={set('matchValue')} onBlur={() => touch('matchValue')} placeholder={matchPlaceholder(form.matchType)} describedBy={note} isInvalid={Boolean(shown('matchValue', errors.matchValue))} />
        <SelectRow title="Group" value={form.groupId} onChange={set('groupId')} options={groups.map((g) => ({ value: String(g.id), label: g.name }))} />
        <SelectRow title="Provider" value={form.providerId} onChange={set('providerId')} options={[{ value: '', label: 'All providers' }, ...providers.map((p) => ({ value: String(p.id), label: p.display_name || p.name }))]} />
      </BoxedGroup>
      <DialogStatus busy={busy} busyText="Saving the rule…" error={error} />
    </ActionDialog>
  );
}
