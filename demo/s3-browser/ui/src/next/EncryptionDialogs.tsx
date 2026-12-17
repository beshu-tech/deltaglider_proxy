import { useId, useState, type ReactNode } from 'react';
import { getBackends, getBucketOrigins, type BackendCapabilityVerdict, type BackendEncryptionMode, type BackendInfo, type EffectiveEncryption, type SectionApplyResponse } from '../adminApi';
import { generateAesKeyHex } from '../aesKeyGen';
import { expandDiff, formatDiffValue } from '../applyDiff';
import { atomicWrites, encryptionUnavailableReason, UNCHECKED_NOTE } from '../atomicWrites';
import { isDowngrade } from '../bucketEncryption';
import { buildEncryptionSectionBody, encryptionKeyEnvVar, type StorageSectionBackends } from '../backendEncryptionPayload';
import {
  bucketEncryptionBody,
  bucketKeyYaml,
  confirmFor,
  currentChoice,
  describeBucketEncryption,
  keyFileName,
  keyFileText,
  suggestKeyEnvVar,
  suggestKeyId,
  type BucketEncryptionChange,
  type BucketEncryptionChoice,
} from '../bucketEncryption';
import { downloadText } from '../useCopyToClipboard';
import { ActionDialog } from '../kit/ActionDialog';
import { ActionRow, BoxedGroup, Breakable, CheckRow, EntryRow, ExpanderRow, PropertyRow, RadioRows } from '../kit/BoxedList';
import { IconButton } from '../kit/Button';
import { SegmentedControl } from '../kit/Field';
import { Callout, DialogStatus } from './DialogParts';
import { CheckAgainButton } from './EncryptionRows';
import {
  appliesToNewWrites,
  backendChange,
  backendChoices,
  backendConfirm,
  backendInputProblem,
  backendKeyConfirmText,
  backendPatch,
  backendReviewText,
  modeOf,
  bucketChange,
  bucketChoiceRows,
  bucketKeyProblems,
  bucketReviewText,
  enablesEncryption,
  keyChangeBlocked,
  KEY_LOSS_NOTE,
  KEY_LOSS_TITLE,
  keyFileNote,
  KEY_SLOT_REASON,
  ONLY_NEW_WRITES,
  refusalText,
  reviewFacts,
  type BackendChange,
  type BucketKeyInput,
  type ReviewFacts,
} from './encryptionView';
import { writeFailure } from './encryptionWrite';
import { useReviewedWrite } from './reviewedWrite';
import { warningSentence } from './settingWrite';
import { useCopy } from './useObjectActions';
import { PURGE_EXPLANATION, PURGE_LABEL } from '../conversionView';

type Conversions = NonNullable<SectionApplyResponse['conversions']>;

/** What a dialog reports after the write: the conversions it started and the server's answer. */
export interface Applied {
  started: Conversions;
  /** The server's answer: the page banner keeps its facts (restart, file, warnings). */
  answer: SectionApplyResponse;
}

const COPIED = 'Key copied';

const WORDS = {
  refusal: refusalText,
  failure: writeFailure,
  conflict: 'The storage settings changed in another tab or by another admin. Nothing is applied. Review the change again',
};

/** What the backend review shows: the change and the setting it starts from, as they were when the review began. */
interface BackendShown {
  change: BackendChange;
  current: BackendInfo['encryption'];
}

/** What the bucket review shows, as it was when the review began. */
interface BucketShown {
  change: BucketEncryptionChange;
  eff: EffectiveEncryption;
  rotating: boolean;
}

/** The atomic-writes state of the backend: a warning with the server's words and Check Again, or the note before the first check. */
function AtomicNote({ backend, capability, proxyUnavailable, proxyChoice, onSessionExpired }: {
  backend: string;
  capability: BackendCapabilityVerdict | undefined;
  proxyUnavailable?: string | null;
  /** The proxy mode is the one in view: show the note of an unchecked backend. */
  proxyChoice: boolean;
  onSessionExpired: () => void;
}) {
  const state = atomicWrites(capability);
  if (state.kind === 'atomic') return null;
  if (state.kind === 'unchecked') return proxyChoice ? <p className="next-dialog-note">{UNCHECKED_NOTE}</p> : null;
  return (
    <BoxedGroup caption={encryptionUnavailableReason(backend, state, proxyUnavailable) ?? undefined}>
      <PropertyRow label="Atomic Writes" value={state.verdict === 'non-cas' ? 'Not supported' : 'Not verified'} action={<CheckAgainButton backend={backend} onSessionExpired={onSessionExpired} />} />
    </BoxedGroup>
  );
}

/** A key that the user must store: shown here only, with Copy; Generate Another replaces it. */
function KeyRow({ label, text, onGenerate }: { label: string; text: string; onGenerate: () => void }) {
  const copy = useCopy();
  return (
    <>
      <PropertyRow label={label} mono below={<Breakable text={text} />} action={<IconButton label="Copy Key" icon="copy" onPress={() => void copy(text, COPIED)} />} />
      <ActionRow label="Generate Another Key" onPress={onGenerate} />
    </>
  );
}

/** What the server plans: the conversion, the versioning notes with the purge box, its warnings, the restart note and the diff. */
function PlanRows({ facts, plan, purge, onPurge, lead }: { facts: ReviewFacts; plan: SectionApplyResponse; purge: boolean; onPurge: (on: boolean) => void; lead: ReactNode }) {
  const diff = expandDiff(Object.entries(plan.diff?.storage ?? {}));
  return (
    <>
      {lead}
      {facts.conversion && <p className="next-dialog-note">{facts.conversion}</p>}
      {facts.versioned.map((w) => (
        <p key={w} className="next-dialog-note">{w}</p>
      ))}
      {facts.offersPurge && (
        <BoxedGroup caption={PURGE_EXPLANATION}>
          <CheckRow title={PURGE_LABEL} isSelected={purge} onChange={onPurge} />
        </BoxedGroup>
      )}
      {facts.warnings.map((w) => (
        <Callout key={w}>{warningSentence(w)}</Callout>
      ))}
      {facts.restart && (
        <p className="next-dialog-note">{['These changes take effect only after a restart of the proxy', ...facts.restart].join('. ')}</p>
      )}
      <BoxedGroup title="Changes" caption={diff.length === 0 && plan.diff ? 'No changes: there is nothing to apply' : undefined}>
        {diff.length > 0 && (
          <ExpanderRow title={`Changed Fields (${diff.length})`}>
            {diff.map((d) => (
              <PropertyRow
                key={`${d.kind}:${d.path}`}
                label={d.path}
                mono
                below={d.kind === 'changed' ? `${formatDiffValue(d.before)} → ${formatDiffValue(d.after)}` : d.kind === 'added' ? `Added: ${formatDiffValue(d.after)}` : `Removed: ${formatDiffValue(d.before)}`}
              />
            ))}
          </ExpanderRow>
        )}
      </BoxedGroup>
    </>
  );
}

const noChanges = (plan: SectionApplyResponse | null) => plan !== null && plan.diff !== undefined && expandDiff(Object.entries(plan.diff.storage ?? {})).length === 0;

const MODE_WORD: Record<BackendEncryptionMode, string> = {
  none: 'No encryption',
  'aes256-gcm-proxy': 'Proxy encryption',
  'sse-kms': 'AWS KMS (SSE-KMS)',
  'sse-s3': 'S3-managed (SSE-S3)',
};

/**
 * Change Encryption of a backend (or Rotate Key): the mode, the key, a
 * review of what the server converts, then one write with If-Match. A
 * downgrade carries its confirmation; the generated key shows only here.
 */
export function BackendEncryptionDialog({ backend, intent, onClose, onApplied, onSessionExpired }: {
  backend: BackendInfo;
  intent: 'change' | 'rotate';
  onClose: () => void;
  onApplied: (applied: Applied) => void;
  onSessionExpired: () => void;
}) {
  const current = backend.encryption;
  const rotating = intent === 'rotate';
  const flow = useReviewedWrite<BackendShown>('storage', onSessionExpired, WORDS);
  const [choice, setChoice] = useState<BackendEncryptionMode | null>(rotating ? 'aes256-gcm-proxy' : null);
  const [key, setKey] = useState(() => (rotating ? generateAesKeyHex() : ''));
  const [stored, setStored] = useState(false);
  const [kmsId, setKmsId] = useState(current.mode === 'sse-kms' ? current.kms_key_id ?? '' : '');
  const [bucketKey, setBucketKey] = useState(true);
  const kmsNote = useId();

  const choices = backendChoices(current, backend.name, backend.capability, backend.backend_type);
  const change = backendChange(choice, key, kmsId, bucketKey);
  const problem = backendInputProblem(change, choice, stored);
  const slot = keyChangeBlocked(current);
  /** Review: the body, the version and the confirmations of this moment are frozen with the plan. */
  const review = () => {
    if (!change || problem !== null || slot || flow.busy) return;
    // The setting that the change starts from is read now, with the section: the page's copy may be old.
    void flow.review<StorageSectionBackends, BackendInfo[]>(
      ({ section: storage, extra: backends }) => {
        const fresh = backends.find((b) => b.name === backend.name);
        if (!fresh) throw new Error(`The backend ${backend.name} is gone`);
        const now = fresh.encryption;
        return { body: buildEncryptionSectionBody(backend.name, backendPatch(change, now), storage), confirm: backendConfirm(backend.name, now, change), shown: { change, current: now } };
      },
      async () => (await getBackends()).backends,
    );
  };

  const pick = (mode: BackendEncryptionMode) => {
    setChoice(mode);
    setStored(false);
    flow.setError(null);
    if (mode === 'aes256-gcm-proxy' && !key) setKey(generateAesKeyHex());
  };

  if (flow.reviewed) {
    const { plan, shown } = flow.reviewed;
    const facts = reviewFacts(plan);
    const downgrade = shown.change.kind === 'none' && shown.current.mode !== 'none';
    return (
      <ActionDialog
        title={rotating ? `Review the New Key of ${backend.name}` : `Review the Encryption of ${backend.name}`}
        target={{ kind: 'Backend', name: backend.name }}
        onEscape={flow.back}
        escapeKeepsInput
        cancel={{ label: 'Back', onPress: flow.back }}
        action={{
          label: 'Apply Encryption',
          variant: downgrade ? 'destructive' : 'suggested',
          isDisabled: noChanges(plan),
          isPending: flow.busy,
          onPress: () => void flow.apply((answer) => onApplied({ started: answer.conversions ?? [], answer })),
        }}
        status={<DialogStatus busy={flow.busy} busyText="Applying the change…" error={flow.error} />}
      >
        <PlanRows
          facts={facts}
          plan={plan}
          purge={flow.purge}
          onPurge={flow.setPurge}
          lead={
            <>
              <BoxedGroup title="What Changes">
                <PropertyRow label="From" value={MODE_WORD[shown.current.mode]} />
                <PropertyRow label="To" value={MODE_WORD[modeOf(shown.change)]} />
              </BoxedGroup>
              <p className="next-dialog-note">{backendReviewText(backend.name, shown.change, shown.current, facts.conversion !== null)}</p>
              {downgrade && <Callout>{`New writes to buckets that follow ${backend.name} are stored as plaintext`}</Callout>}
            </>
          }
        />
      </ActionDialog>
    );
  }

  return (
    <ActionDialog
      title={rotating ? `Rotate the Key of ${backend.name}` : `Change Encryption of ${backend.name}`}
      onEscape={onClose}
      cancel={{ label: 'Cancel', onPress: onClose }}
      action={{ label: 'Review', isDisabled: problem !== null || slot, isPending: flow.busy, onPress: review }}
      isBusy={flow.busy}
      status={<DialogStatus busy={flow.busy} busyText="Checking the change…" error={flow.error} />}
    >
      {rotating ? (
        <p className="next-dialog-note">A new key encrypts new writes. The current key stays as a decrypt-only legacy key, so the old objects stay readable. A re-encrypt job moves them to the new key</p>
      ) : (
        <BoxedGroup title="Encryption of New Writes" caption={slot ? KEY_SLOT_REASON : 'A bucket without an encryption setting of its own takes this setting'}>
          <RadioRows
            label="Encryption of New Writes"
            value={choice ?? ''}
            onChange={(v) => pick(v as BackendEncryptionMode)}
            options={choices.map((c) => ({ value: c.value, label: c.label, subtitle: c.blocked ?? c.subtitle, isDisabled: c.blocked !== null }))}
          />
        </BoxedGroup>
      )}
      <AtomicNote backend={backend.name} capability={backend.capability} proxyUnavailable={backend.proxy_unavailable} proxyChoice={choice === 'aes256-gcm-proxy'} onSessionExpired={onSessionExpired} />
      {choice === 'none' && current.mode !== 'none' && (
        <Callout>{`New writes to backend ${backend.name} will be stored as plaintext. Objects that are already encrypted stay readable while a key is configured`}</Callout>
      )}
      {choice === 'aes256-gcm-proxy' && key && <Callout>{`${KEY_LOSS_TITLE}. ${KEY_LOSS_NOTE}`}</Callout>}
      {choice === 'aes256-gcm-proxy' && key && (
        <BoxedGroup title="New Key">
          <KeyRow label="Generated Key (64 Hex Characters, Shown Once)" text={key} onGenerate={() => {
            setKey(generateAesKeyHex());
            setStored(false);
          }} />
          <CheckRow title={backendKeyConfirmText(backend.name)} isSelected={stored} onChange={setStored} />
        </BoxedGroup>
      )}
      {choice === 'aes256-gcm-proxy' && key && <p className="next-dialog-note">{keyFileNote(encryptionKeyEnvVar(backend.name))}</p>}
      {choice === 'sse-kms' && (
        <BoxedGroup title="KMS Key" captionId={kmsNote} caption="An ARN or an alias of a key in AWS KMS">
          <EntryRow label="KMS Key ARN or Alias" mono isRequired value={kmsId} onChange={setKmsId} describedBy={kmsNote} placeholder="arn:aws:kms:us-east-1:123456789012:key/abcd-efgh" />
          <CheckRow title="Enable S3 bucket keys" subtitle="Fewer KMS requests on bursty traffic" isSelected={bucketKey} onChange={setBucketKey} />
        </BoxedGroup>
      )}
      {choice && appliesToNewWrites(backend.name, choice) && <p className="next-dialog-note">{appliesToNewWrites(backend.name, choice)}</p>}
      {problem && choice !== null && <p className="next-dialog-note">{problem}</p>}
    </ActionDialog>
  );
}

const keyBinding = (bucket: string, k: BucketKeyInput) => `${bucket}\u0000${k.keyId}\u0000${k.key}`;

/**
 * The key of a bucket: generated here (shown once, confirmed by its last 6
 * characters) or pasted. The key file names the bucket and the key id; a
 * change of either clears the confirmation and marks a downloaded file stale.
 */
function BucketKeyRows({ bucket, backend, input, onChange, usedKeyIds, downloadedFor, onDownloaded, tailFor }: {
  bucket: string;
  backend: string;
  input: BucketKeyInput;
  onChange: (next: BucketKeyInput) => void;
  usedKeyIds: string[];
  downloadedFor: string | null;
  onDownloaded: (binding: string) => void;
  tailFor: string;
}) {
  const copy = useCopy();
  const sourceLabel = useId();
  const problems = bucketKeyProblems(input, usedKeyIds);
  const binding = keyBinding(bucket, input);
  const stale = downloadedFor !== null && downloadedFor !== binding;
  const envVar = suggestKeyEnvVar(bucket);
  const yaml = `${envVar}=<the key>\n\n${bucketKeyYaml({ bucket, backend, keyId: input.keyId, envVar })}`;
  const tail = tailFor === binding ? input.tail : '';
  const typed = tail.length === 6;
  return (
    <>
      <Callout>{`${KEY_LOSS_TITLE}. ${KEY_LOSS_NOTE}`}</Callout>
      <section className="kit-group">
        <h3 id={sourceLabel} className="kit-group__title">Key Source</h3>
        <SegmentedControl
          labelledBy={sourceLabel}
          value={input.source}
          onChange={(source) => onChange({ ...input, source, key: source === 'generate' ? generateAesKeyHex() : '', tail: '' })}
          options={[{ value: 'generate', label: 'Generate a key' }, { value: 'paste', label: 'Paste a key' }]}
        />
      </section>
      <BoxedGroup caption={problems.keyId ?? 'Stamped on every object: letters, digits, dots, underscores and hyphens'}>
        <EntryRow label="Key ID" mono isRequired value={input.keyId} onChange={(v) => onChange({ ...input, keyId: v.trim() })} isInvalid={Boolean(problems.keyId)} />
      </BoxedGroup>
      {input.source === 'generate' ? (
        <BoxedGroup title="New Key" caption={stale ? 'The key file that you downloaded names another bucket or key id. Download it again' : undefined}>
          <KeyRow label="Generated Key (64 Hex Characters, Shown Once)" text={input.key} onGenerate={() => onChange({ ...input, key: generateAesKeyHex(), tail: '' })} />
          <ActionRow
            icon="download"
            label="Download Key File"
            onPress={() => {
              downloadText(keyFileText({ bucket, backend, keyId: input.keyId, key: input.key }), keyFileName(bucket, input.keyId));
              onDownloaded(binding);
            }}
          />
          <EntryRow
            label="Last 6 Characters of the Key"
            mono
            isRequired
            value={tail}
            onChange={(v) => onChange({ ...input, tail: v.slice(0, 6) })}
            isInvalid={typed && Boolean(problems.tail)}
            placeholder="Type them to confirm that you stored the key"
          />
        </BoxedGroup>
      ) : (
        <BoxedGroup caption={input.key && problems.key ? problems.key : 'Exactly 64 hexadecimal characters'}>
          <EntryRow label="Key" mono isRequired password={{ showLabel: 'Show Key', hideLabel: 'Hide Key' }} value={input.key} onChange={(v) => onChange({ ...input, key: v.trim() })} isInvalid={Boolean(input.key && problems.key)} />
        </BoxedGroup>
      )}
      <BoxedGroup title="Keep the Key Out of the Config File" caption="When you apply, the proxy writes the key into the config file. To keep it out, set it in an environment variable and reference it from the YAML">
        <PropertyRow label="Environment and YAML" below={<span className="next-snippet kit-mono">{yaml}</span>} action={<IconButton label="Copy Snippet" icon="copy" onPress={() => void copy(yaml, 'Snippet copied')} />} />
      </BoxedGroup>
      {typed && problems.tail && input.source === 'generate' && <p role="alert" className="next-dialog-note kit-dialog__error">{problems.tail}</p>}
    </>
  );
}

/**
 * Change Encryption of a bucket (or Rotate Key): Inherit, a bucket key, SSE
 * or Off, the review of what the server converts, then one write with
 * If-Match. A downgrade and the removal of a key carry their confirmation.
 */
export function BucketEncryptionDialog({ bucket, eff, capability, intent, onClose, onApplied, onSessionExpired }: {
  bucket: string;
  eff: EffectiveEncryption;
  capability: BackendCapabilityVerdict | undefined;
  intent: 'change' | 'rotate';
  onClose: () => void;
  onApplied: (applied: Applied & { converting: boolean }) => void;
  onSessionExpired: () => void;
}) {
  const rotating = intent === 'rotate';
  const current = currentChoice(eff);
  const flow = useReviewedWrite<BucketShown>('storage', onSessionExpired, WORDS);
  const [choice, setChoice] = useState<BucketEncryptionChoice | null>(null);
  const [keyInput, setKeyInput] = useState<BucketKeyInput>(() => ({ source: 'generate', key: generateAesKeyHex(), keyId: suggestKeyId(bucket), tail: '' }));
  const [tailFor, setTailFor] = useState(() => keyBinding(bucket, keyInput));
  const [downloadedFor, setDownloadedFor] = useState<string | null>(null);
  const [kms, setKms] = useState({ id: eff.mode === 'sse-kms' ? eff.kms_key_id ?? '' : '', bucketKey: true });
  const kmsNote = useId();
  const rows = bucketChoiceRows(eff, capability);
  const selected = choice ?? current;
  const editing = rotating || selected !== current;
  const used = [eff.key_id, eff.legacy_key_id].filter((x): x is string => !!x);
  // The typed characters belong to the key, its id and the bucket: any change of them clears the field.
  const binding = keyBinding(bucket, keyInput);
  const input = tailFor === binding ? keyInput : { ...keyInput, tail: '' };
  const change: BucketEncryptionChange | null = editing ? bucketChange(selected, rotating, input, used, kms) : null;
  const proxyKey = rotating || selected === 'bucket-key';

  const setKey = (next: BucketKeyInput) => {
    setKeyInput(next);
    // Only typing the characters binds them; a change of the key or its id leaves them bound to the old one.
    if (next.tail !== input.tail) setTailFor(keyBinding(bucket, next));
    flow.setError(null);
  };
  const done = (answer: SectionApplyResponse) => {
    const started = answer.conversions ?? [];
    onApplied({ started, answer, converting: started.some((c) => c.bucket === bucket) });
  };
  const problem = !change ? (selected === 'sse-kms' && !rotating ? 'Enter the KMS key ARN or alias' : proxyKey ? Object.values(bucketKeyProblems(input, used))[0] ?? null : 'Choose another setting') : null;
  /** Review: the body, the version and the confirmations of this moment are frozen with the plan. */
  const review = () => {
    if (!change || problem !== null || flow.busy) return;
    // The effective encryption, the pin and the key to confirm come from the read of this moment, not from the page.
    void flow.review<unknown, EffectiveEncryption>(
      ({ extra: now }) => ({ body: bucketEncryptionBody(bucket, now, change), confirm: confirmFor(bucket, now, change), shown: { change, eff: now, rotating } }),
      async () => {
        const now = (await getBucketOrigins()).buckets.find((b) => b.name === bucket)?.effective_encryption;
        if (!now) throw new Error(`The bucket ${bucket} is gone`);
        return now;
      },
    );
  };

  if (flow.reviewed) {
    const { plan, shown } = flow.reviewed;
    const facts = reviewFacts(plan);
    const text = bucketReviewText(bucket, shown.eff, shown.change, shown.rotating);
    const enabling = enablesEncryption(shown.eff, shown.change);
    const downgrade = isDowngrade(shown.eff, shown.change);
    return (
      <ActionDialog
        title={`Review the Encryption of ${bucket}`}
        target={{ kind: 'Bucket', name: bucket }}
        onEscape={flow.back}
        escapeKeepsInput
        cancel={{ label: 'Back', onPress: flow.back }}
        action={{ label: 'Apply Encryption', variant: downgrade ? 'destructive' : 'suggested', isDisabled: noChanges(plan), isPending: flow.busy, onPress: () => void flow.apply(done) }}
        status={<DialogStatus busy={flow.busy} busyText="Applying the change…" error={flow.error} />}
      >
        <PlanRows
          facts={facts}
          plan={plan}
          purge={flow.purge}
          onPurge={flow.setPurge}
          lead={
            <>
              <BoxedGroup title="What Changes">
                <PropertyRow label="From" value={describeBucketEncryption(shown.eff).label} />
              </BoxedGroup>
              {text && <p className="next-dialog-note">{text}</p>}
              {!facts.conversion && (enabling || shown.change.kind === 'bucket-key') && <p className="next-dialog-note">{ONLY_NEW_WRITES}</p>}
              {downgrade && <Callout>{`New writes to ${bucket} are stored as plaintext`}</Callout>}
            </>
          }
        />
      </ActionDialog>
    );
  }

  return (
    <ActionDialog
      title={rotating ? `Rotate the Key of ${bucket}` : `Change Encryption of ${bucket}`}
      onEscape={onClose}
      cancel={{ label: 'Cancel', onPress: onClose }}
      action={{ label: 'Review', isDisabled: change === null, isPending: flow.busy, onPress: review }}
      isBusy={flow.busy}
      status={<DialogStatus busy={flow.busy} busyText="Checking the change…" error={flow.error} />}
    >
      {rotating ? (
        <p className="next-dialog-note">A new key encrypts new writes. The current key stays as a decrypt-only legacy key, so the old objects stay readable. A re-encrypt job moves them to the new key</p>
      ) : (
        <BoxedGroup title="Encryption of This Bucket" caption={`Now: ${describeBucketEncryption(eff).label}`}>
          <RadioRows
            label="Encryption of This Bucket"
            value={selected}
            onChange={(c) => {
              setChoice(c === current ? null : c);
              flow.setError(null);
            }}
            options={rows.map((r) => ({ value: r.value, label: r.label, subtitle: r.subtitle, isDisabled: r.blocked !== null }))}
          />
        </BoxedGroup>
      )}
      <AtomicNote backend={eff.backend} capability={capability} proxyUnavailable={eff.proxy_unavailable} proxyChoice={proxyKey} onSessionExpired={onSessionExpired} />
      {editing && proxyKey && (
        <BucketKeyRows bucket={bucket} backend={eff.backend} input={input} onChange={setKey} usedKeyIds={used} downloadedFor={downloadedFor} onDownloaded={setDownloadedFor} tailFor={tailFor} />
      )}
      {editing && selected === 'sse-kms' && !rotating && (
        <BoxedGroup title="KMS Key" captionId={kmsNote} caption="An ARN or an alias of a key in AWS KMS">
          <EntryRow label="KMS Key ARN or Alias" mono isRequired value={kms.id} onChange={(id) => setKms({ ...kms, id })} describedBy={kmsNote} placeholder="arn:aws:kms:eu-central-1:123456789012:key/abcd-efgh" />
          <CheckRow title="Enable S3 bucket keys" subtitle="Fewer KMS requests" isSelected={kms.bucketKey} onChange={(bucketKey) => setKms({ ...kms, bucketKey })} />
        </BoxedGroup>
      )}
      {editing && selected === 'off' && !rotating && eff.encrypts && (
        <Callout>New writes to this bucket will be stored as plaintext. Objects that are already encrypted stay readable. Run the re-encrypt job afterwards to decrypt them</Callout>
      )}
      {problem && editing && <p className="next-dialog-note">{problem}</p>}
    </ActionDialog>
  );
}
