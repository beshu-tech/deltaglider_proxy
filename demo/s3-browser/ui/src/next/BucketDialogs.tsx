import { useEffect, useId, useState } from 'react';
import { useQuery } from '@tanstack/react-query';
import { getBucketEncryptionPreview, type BackendInfo } from '../adminApi';
import { atomicWrites, needsAtomicWrites } from '../atomicWrites';
import { BUCKET_PROBE_CAP, BUCKET_PROBE_TIMEOUT_MS, bucketDeleteRefusalText, classifyBucketDeleteRefusal } from '../bucketDelete';
import { describeBucketEncryption } from '../bucketEncryption';
import { bucketNameError, exampleBucketName } from '../bucketName';
import { ApiError, isSessionExpired } from '../errorHandling';
import { StorageAskCancelled } from '../confirmBroker';
import { qk } from '../queries/keys';
import { countBucketObjects } from '../s3client';
import { ActionDialog } from '../kit/ActionDialog';
import { BoxedGroup, EntryRow, PropertyRow, SelectRow } from '../kit/BoxedList';
import { Dialog } from '../kit/Dialog';
import { StatusText } from '../kit/Status';
import { useTouched } from '../kit/useTouched';
import { deleteBucketText, newBucketNameError, normalPrefix, prefixError, prefixNote, type ContentCheck } from './bucketsView';
import { DialogStatus } from './DialogParts';
import { failureSentence } from './errorText';
import { fieldSentence } from './usersView';

/** The sentence of a failed dialog write, or null after a session expiry (the app signs in again). */
function dialogError(e: unknown, fallback: string, onSessionExpired: () => void): string | null {
  if (!isSessionExpired(e)) return failureSentence(e, fallback);
  onSessionExpired();
  return null;
}

/** The admin route and S3 both say "taken" for an existing name; a 409 for lack of atomic writes is not that. */
function isTakenName(e: unknown): boolean {
  return e instanceof ApiError && ((e.status === 409 && e.code !== 'atomic_writes_required') || e.code === 'BucketAlreadyOwnedByYou' || e.code === 'BucketAlreadyExists');
}

/**
 * New Bucket: a name, and the backend when there is a choice. The bucket gets
 * the encryption of its backend; the dialog shows the server's answer first.
 */
export function NewBucketDialog({ existing, backends, defaultBackend, create, onClose, onSessionExpired }: {
  existing: readonly string[];
  backends: BackendInfo[];
  defaultBackend: string | null;
  /** `backend` is set only when there is a choice (one backend: the S3 create). */
  create: (name: string, backend: string | undefined) => Promise<void>;
  onClose: () => void;
  onSessionExpired: () => void;
}) {
  const encNote = useId();
  const [name, setName] = useState('');
  const [backend, setBackend] = useState(defaultBackend ?? backends[0]?.name ?? '');
  const [taken, setTaken] = useState<string | null>(null);
  const { touch, shown } = useTouched<'name'>();
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const trimmed = name.trim();
  const problem = newBucketNameError(name, taken ? [...existing, taken] : existing, bucketNameError(trimmed));
  const choose = backends.length > 1;
  const target = backend || defaultBackend || backends[0]?.name;
  const preview = useQuery({
    queryKey: qk.backends.encryptionPreview(trimmed, target),
    queryFn: () => getBucketEncryptionPreview(trimmed, target ?? ''),
    enabled: !problem && Boolean(target),
    retry: false,
  });
  const p = preview.data;
  // A bucket that would encrypt with the proxy on a backend without atomic writes is refused by the server.
  const blocked = p && p.mode === 'aes256-gcm-proxy' && target ? needsAtomicWrites(target, atomicWrites(p.capability ?? backends.find((b) => b.name === target)?.capability)) : null;
  const submit = async () => {
    if (problem || blocked || busy) return;
    setBusy(true);
    setError(null);
    try {
      await create(trimmed, choose ? backend : undefined);
    } catch (e) {
      if (e instanceof StorageAskCancelled) {
        setBusy(false);
        return;
      }
      if (isTakenName(e)) {
        setTaken(trimmed);
        touch('name');
      } else setError(dialogError(e, 'The proxy did not create the bucket', onSessionExpired));
      setBusy(false);
    }
  };
  const nameError = shown('name', problem);
  return (
    <ActionDialog
      title="New Bucket"
      onEscape={onClose}
      cancel={{ label: 'Cancel', onPress: onClose }}
      action={{ label: 'Create Bucket', onPress: () => void submit(), isDisabled: Boolean(problem) || Boolean(blocked), isPending: busy }}
    >
      <BoxedGroup>
        <EntryRow
          label="Name"
          help={nameError ? <StatusText tone="bad">{nameError}</StatusText> : shown('name', 'touched') ? <StatusText tone="ok">Name is available</StatusText> : 'Lowercase letters, digits, dots and hyphens, 3 to 63 characters'}
          mono
          autoFocus
          isRequired
          placeholder={exampleBucketName(existing)}
          value={name}
          onChange={(v) => {
            setName(v);
            touch('name');
            setError(null);
          }}
          onBlur={() => touch('name')}
          isInvalid={Boolean(nameError)}
        />
        {choose && (
          <SelectRow
            title="Backend"
            subtitle="Changing it later means a migration"
            value={backend}
            onChange={setBackend}
            options={backends.map((b) => ({ value: b.name, label: b.name === defaultBackend ? `${b.name} (default)` : b.name }))}
          />
        )}
      </BoxedGroup>
      {(p || !problem) && (
        <BoxedGroup captionId={encNote} caption={blocked ? <StatusText tone="bad">{`${fieldSentence(blocked)}. Choose another backend`}</StatusText> : 'The bucket gets the encryption of its backend'}>
          <PropertyRow label="Encryption" value={p ? describeBucketEncryption(p).label : 'Checking…'} />
        </BoxedGroup>
      )}
      <DialogStatus busy={busy} busyText="Creating the bucket…" error={error} />
    </ActionDialog>
  );
}

/** Add Public Prefix: one prefix whose objects anyone can read. */
export function AddPrefixDialog({ bucket, existing, add, onClose, onSessionExpired }: {
  bucket: string;
  existing: readonly string[];
  add: (prefix: string) => Promise<void>;
  onClose: () => void;
  onSessionExpired: () => void;
}) {
  const note = useId();
  const [text, setText] = useState('');
  const { touch, shown } = useTouched<'prefix'>();
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const problem = prefixError(text, existing);
  const submit = async () => {
    if (problem || busy) return;
    setBusy(true);
    setError(null);
    try {
      await add(normalPrefix(text));
    } catch (e) {
      setError(dialogError(e, 'The proxy did not add the prefix', onSessionExpired));
      setBusy(false);
    }
  };
  const shownError = shown('prefix', problem === 'Enter a prefix' ? undefined : problem);
  return (
    <ActionDialog
      title={`Add Public Prefix to ${bucket}`}
      onEscape={onClose}
      cancel={{ label: 'Cancel', onPress: onClose }}
      action={{ label: 'Add Prefix', onPress: () => void submit(), isDisabled: Boolean(problem), isPending: busy }}
    >
      <BoxedGroup captionId={note} caption={shownError ? <StatusText tone="bad">{shownError}</StatusText> : (prefixNote(text) ?? 'Anyone can read and list the objects below it, with no credentials')}>
        <EntryRow
          label="Prefix"
          mono
          autoFocus
          isRequired
          placeholder="builds/"
          value={text}
          onChange={(v) => {
            setText(v);
            touch('prefix');
            setError(null);
          }}
          describedBy={note}
          isInvalid={Boolean(shownError)}
        />
      </BoxedGroup>
      <DialogStatus busy={busy} busyText="Adding the prefix…" error={error} />
    </ActionDialog>
  );
}

/** A small listing that says whether the bucket is empty; a slow or failed one does not block the delete. */
function useContentCheck(bucket: string | null): ContentCheck {
  const [check, setCheck] = useState<ContentCheck>({ state: 'checking' });
  useEffect(() => {
    if (!bucket) return;
    let live = true;
    const settle = (next: ContentCheck) => {
      if (!live) return;
      live = false;
      setCheck(next);
    };
    setCheck({ state: 'checking' });
    const timer = window.setTimeout(() => settle({ state: 'error' }), BUCKET_PROBE_TIMEOUT_MS);
    countBucketObjects(bucket, BUCKET_PROBE_CAP).then(
      (r) => settle({ state: 'known', count: r.count, truncated: r.truncated }),
      () => settle({ state: 'error' }),
    );
    return () => {
      live = false;
      window.clearTimeout(timer);
    };
  }, [bucket]);
  return check;
}

/** Delete Bucket asks first: only an empty bucket goes, and it cannot come back. */
export function DeleteBucketDialog({ bucket, settings, counted, onCancel, remove, onSessionExpired }: {
  bucket: string | null;
  /** The stored settings of the bucket name, which stay after the delete. */
  settings: Parameters<typeof deleteBucketText>[2];
  /** The object count that the bucket page shows (the running counter), when known. */
  counted?: number;
  onCancel: () => void;
  remove: (name: string) => Promise<void>;
  onSessionExpired: () => void;
}) {
  const check = useContentCheck(bucket);
  const { text, blocked } = deleteBucketText(bucket ?? '', check, settings, counted);
  const run = async (): Promise<string | null> => {
    if (!bucket) return null;
    try {
      await remove(bucket);
      return null;
    } catch (e) {
      // The proxy's BucketNotEmpty names what remains (bucketDelete.ts).
      const refusal = e instanceof ApiError ? classifyBucketDeleteRefusal(e.code, e.detail ?? e.message) : null;
      if (refusal) return fieldSentence(bucketDeleteRefusalText(bucket, refusal));
      return dialogError(e, 'The proxy did not delete the bucket', onSessionExpired);
    }
  };
  return (
    <Dialog
      isOpen={bucket !== null}
      title={`Delete Bucket ${bucket ?? ''}?`}
      actionLabel="Delete Bucket"
      busyLabel="Deleting…"
      destructive
      target={{ kind: 'Bucket', name: bucket ?? '' }}
      isActionDisabled={blocked}
      onCancel={onCancel}
      onAction={run}
    >
      <p role="status">{text}</p>
    </Dialog>
  );
}
