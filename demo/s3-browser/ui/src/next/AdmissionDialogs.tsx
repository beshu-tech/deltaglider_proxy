import { useId, useState } from 'react';
import type { AdmissionBlock } from '../adminApi';
import { isSessionExpired } from '../errorHandling';
import { ActionDialog } from '../kit/ActionDialog';
import { BoxedGroup, CheckRows, EntryRow, RadioRows, TextAreaRow } from '../kit/BoxedList';
import { StatusText } from '../kit/Status';
import { useTouched } from '../kit/useTouched';
import { METHODS } from '../schemas/admissionSchema';
import { blockOf, ruleChange, ruleErrors, ruleFormOf, type ActionKind, type RuleField, type RuleForm, type Setting, type Signed } from './admissionView';
import { Callout, DialogStatus } from './DialogParts';
import { failureSentence } from './errorText';

const ACTIONS: Array<{ value: ActionKind; label: string; subtitle: string }> = [
  { value: 'deny', label: 'Deny', subtitle: 'A 403 Access Denied answer' },
  { value: 'reject', label: 'Reject with a status', subtitle: 'A 4xx or 5xx answer with your message' },
  { value: 'allow-anonymous', label: 'Allow without authentication', subtitle: 'Reads and listings as the anonymous user; no write' },
  { value: 'continue', label: 'Go to authentication', subtitle: 'The rules below it are not checked' },
];

/** Add Rule and Edit Rule. `save` gets the rule and the effect the user saw (`Effect.key`); a failure stays in the dialog. A change that gives access or refuses requests says so before the save. */
export function RuleDialog({ held, list, setting, save, onClose, onSessionExpired }: {
  /** The rule as it was when the dialog opened; null: a new rule. */
  held: AdmissionBlock | null;
  /** The rules now; a new rule goes last. */
  list: AdmissionBlock[];
  setting: Setting;
  save: (block: AdmissionBlock, key: string) => Promise<void>;
  onClose: () => void;
  onSessionExpired: () => void;
}) {
  const note = useId();
  const ipNote = useId();
  const methodsLabel = useId();
  const warning = useId();
  const [form, setForm] = useState<RuleForm>(() => ruleFormOf(held));
  const { touch, shown } = useTouched<RuleField>();
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const errors = ruleErrors(form, list.filter((b) => b.name !== held?.name).map((b) => b.name), held);
  const valid = Object.keys(errors).length === 0;
  const block = blockOf(form);
  const effect = valid ? ruleChange(list, held, block, setting) : null;
  const risk = effect?.text ?? null;
  const set = <K extends keyof RuleForm>(k: K) => (value: RuleForm[K]) => {
    setForm((f) => ({ ...f, [k]: value }));
    if (k === 'name' || k === 'ips' || k === 'status') touch(k as RuleField);
    setError(null);
  };
  const submit = async () => {
    if (!valid || busy) return;
    setBusy(true);
    setError(null);
    try {
      await save(block, effect?.key ?? '');
    } catch (e) {
      if (isSessionExpired(e)) onSessionExpired();
      else setError(failureSentence(e, 'The proxy did not save the rule'));
      setBusy(false);
    }
  };
  const nameError = shown('name', errors.name);
  const ipError = shown('ips', errors.ips);
  const statusError = shown('status', errors.status);
  const signedError = errors.signed;
  const matchError = errors.match;
  const signedOptions: Array<{ value: Signed; label: string; subtitle?: string }> = [
    { value: 'any', label: 'Signed or unsigned', subtitle: form.action === 'allow-anonymous' ? 'With this action: unsigned only' : undefined },
    { value: 'signed', label: 'Signed only', subtitle: 'Any Authorization header or presigned URL' },
    { value: 'unsigned', label: 'Unsigned only', subtitle: 'Neither; a browser form upload (POST) counts as unsigned' },
  ];
  return (
    <ActionDialog
      title={held ? 'Edit Rule' : 'Add Rule'}
      target={held ? { kind: 'Rule', name: held.name } : { kind: 'New', name: 'Rule' }}
      onEscape={onClose}
      cancel={{ label: 'Cancel', onPress: onClose }}
      action={{ label: held ? 'Save Rule' : 'Add Rule', onPress: () => void submit(), isDisabled: !valid, isPending: busy, variant: risk ? 'destructive' : 'suggested' }}
      describedBy={risk ? warning : undefined}
    >
      <BoxedGroup captionId={note} caption={nameError ? <StatusText tone="bad">{nameError}</StatusText> : 'Letters, digits and _ : . - only. Refusals and logs name it'}>
        <EntryRow label="Name" mono isRequired autoFocus value={form.name} onChange={set('name')} onBlur={() => touch('name')} describedBy={note} isInvalid={Boolean(nameError)} placeholder="deny-known-bad-ips" />
      </BoxedGroup>

      <BoxedGroup title="When a Request Matches" intro={matchError ? <StatusText tone="bad">{matchError}</StatusText> : undefined}>
        <EntryRow label="Bucket" help="Every condition must match. An empty condition matches any value. The bucket is an exact name: * is a bucket named *" mono value={form.bucket} onChange={set('bucket')} placeholder="Any bucket" />
        <EntryRow label="Key Pattern" mono value={form.glob} onChange={set('glob')} placeholder="Any key, or a pattern: builds/**" />
      </BoxedGroup>
      <section className="kit-group">
        <h3 id={methodsLabel} className="kit-group__title">Methods</h3>
        <CheckRows labelledBy={methodsLabel} value={form.methods} onChange={set('methods')} options={METHODS.map((m) => ({ value: m, label: m }))} />
        <p className="kit-group__caption">None checked matches any method. With a bucket or a key pattern, GET and HEAD count as one read</p>
      </section>
      <BoxedGroup
        captionId={ipNote}
        caption={
          ipError ? (
            <StatusText tone="bad">{ipError}</StatusText>
          ) : (
            <>
              One IP address or network per line, up to 4096. Behind a reverse proxy this is the proxy’s address, unless <code className="kit-mono">DGP_TRUST_PROXY_HEADERS</code> is on and the proxy’s address is in <code className="kit-mono">DGP_TRUSTED_PROXY_CIDRS</code>
            </>
          )
        }
      >
        <TextAreaRow label="Source Addresses" mono value={form.ips} onChange={set('ips')} onBlur={() => touch('ips')} describedBy={ipNote} isInvalid={Boolean(ipError)} placeholder={'203.0.113.5\n198.51.100.0/24'} />
      </BoxedGroup>
      <BoxedGroup title="Signature" caption={signedError ? <StatusText tone="bad">{signedError}</StatusText> : undefined}>
        <RadioRows label="Signature" value={form.signed} onChange={set('signed')} options={signedOptions} />
      </BoxedGroup>

      <BoxedGroup title="Then">
        <RadioRows label="Then" value={form.action} onChange={set('action')} options={ACTIONS} />
      </BoxedGroup>
      {form.action === 'reject' && (
        <BoxedGroup>
          <EntryRow label="Status Code" help={statusError ? <StatusText tone="bad">{statusError}</StatusText> : undefined} mono isRequired value={form.status} onChange={set('status')} onBlur={() => touch('status')} isInvalid={Boolean(statusError)} placeholder="503" />
          <EntryRow label="Message" help="With no message, the answer names the rule" value={form.message} onChange={set('message')} placeholder="Maintenance in progress, try again later" />
        </BoxedGroup>
      )}
      {risk && <Callout id={warning}>{risk}</Callout>}
      <DialogStatus busy={busy} busyText="Saving the rule…" error={error} />
    </ActionDialog>
  );
}
