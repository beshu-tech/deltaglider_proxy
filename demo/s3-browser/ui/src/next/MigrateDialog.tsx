import { useQueryClient } from '@tanstack/react-query';
import { useId, useRef, useState } from 'react';
import { createMigrateJob, type BackendInfo } from '../adminApi';
import { MIRROR_OPTION_LABEL, migrateErrorInModalWords } from '../backendFacts';
import { describeBucketEncryption } from '../bucketEncryption';
import { ApiError, isSessionExpired } from '../errorHandling';
import { migrateDropsEncryption, migrateStartArgs, migrateTargets } from '../migratePlan';
import { qk } from '../queries/keys';
import { ActionDialog } from '../kit/ActionDialog';
import { BoxedGroup, CheckRow, EmptyRow, PropertyRow, RadioRows } from '../kit/BoxedList';
import { NO_VALUE } from '../kit/logic';
import { StatusText } from '../kit/Status';
import { migrateEncryptionText, movesText, targetSubtitle, whileMigratingText } from './bucketJobsView';
import type { BucketRow } from './bucketsView';
import { Callout, DialogStatus } from './DialogParts';
import { failureText } from './errorText';
import { fieldSentence } from './usersView';

/**
 * Migrate Bucket: the target, what the move does to the encryption of the
 * data, and the two options. It sends the classic dialog's one request
 * (migratePlan.ts): a downgrade only with the acknowledgement, which the
 * request carries as the server's confirmation header.
 */
export function MigrateDialog({ bucket, backends, onClose, onStarted, onSessionExpired }: {
  bucket: Pick<BucketRow, 'name' | 'backend' | 'effective' | 'readOnly' | 'usage'>;
  backends: BackendInfo[];
  onClose: () => void;
  onStarted: (target: string) => Promise<void> | void;
  onSessionExpired: () => void;
}) {
  const qc = useQueryClient();
  const encNote = useId();
  const optNote = useId();
  const [target, setTarget] = useState<string | null>(null);
  const [ack, setAck] = useState(false);
  const [deleteSource, setDeleteSource] = useState(false);
  const [mirror, setMirror] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  // A second Enter or press while the request runs sends nothing.
  const sending = useRef(false);
  const targets = migrateTargets(backends, bucket.backend, true);
  const picked = targets.find((t) => t.name === target);
  const drops = migrateDropsEncryption(bucket.effective, backends.find((b) => b.name === target));
  const choice = { bucket: bucket.name, target, targetGated: Boolean(picked?.gated), dropsEncryption: drops, plaintextAck: ack, deleteSource, mirror };
  const args = migrateStartArgs(choice);
  const destructive = deleteSource || mirror || drops;

  const change = (next: () => void) => {
    next();
    setError(null);
  };
  const submit = async () => {
    if (!args || sending.current) return;
    sending.current = true;
    setBusy(true);
    setError(null);
    try {
      await createMigrateJob(...args);
      await qc.invalidateQueries({ queryKey: qk.jobs.all() });
      await onStarted(args[1]);
    } catch (e) {
      if (isSessionExpired(e)) onSessionExpired();
      // A refusal names its reason; the dialog says it in its own words, next to the options that change it.
      else if (e instanceof ApiError && e.status >= 400 && e.status < 500 && e.detail) setError(`The migration did not start. ${fieldSentence(migrateErrorInModalWords(e.detail))}`);
      else setError(fieldSentence(failureText(e, 'The proxy did not start the migration')));
      sending.current = false;
      setBusy(false);
    }
  };

  const source = bucket.effective ? describeBucketEncryption(bucket.effective).label : NO_VALUE;
  return (
    <ActionDialog
      title={`Migrate Bucket ${bucket.name}`}
      onEscape={onClose}
      cancel={{ label: 'Cancel', onPress: onClose }}
      action={{ label: 'Migrate Bucket', variant: destructive ? 'destructive' : 'suggested', onPress: () => void submit(), isDisabled: !args, isPending: busy }}
    >
      <BoxedGroup title="What Moves" caption="A background job copies every object, checks the copies, then switches the bucket to the target. It goes on after a restart">
        <PropertyRow label="From" mono value={bucket.backend ?? NO_VALUE} below={source} />
        <PropertyRow label="Size" value={movesText(bucket.usage) ?? 'Not counted yet'} />
      </BoxedGroup>
      <BoxedGroup
        title="Target Backend"
        captionId={encNote}
        caption={drops ? <StatusText tone="bad">{migrateEncryptionText(bucket.effective, picked, drops)}</StatusText> : migrateEncryptionText(bucket.effective, picked, drops)}
      >
        {targets.length === 0 ? (
          <EmptyRow>No other backend</EmptyRow>
        ) : (
          <RadioRows
            label="Target Backend"
            value={target ?? ''}
            onChange={(v) => change(() => {
              setTarget(v);
              setAck(false);
            })}
            options={targets.map((t) => ({ value: t.name, label: t.name, subtitle: targetSubtitle(t), isDisabled: t.gated }))}
          />
        )}
      </BoxedGroup>
      {drops && picked && (
        <BoxedGroup>
          <CheckRow
            title={`I understand that the objects are stored unencrypted on ${picked.name}`}
            subtitle={`The bucket is encrypted at rest now (${source}). Objects already stored keep their encryption on ${bucket.backend ?? 'the source'}`}
            isSelected={ack}
            onChange={(on) => change(() => setAck(on))}
          />
        </BoxedGroup>
      )}
      <BoxedGroup title="Options" captionId={optNote} caption="When the destination bucket already holds objects, the job refuses to start: an old safety copy there would bring back objects deleted since">
        <CheckRow
          title="Delete the source objects after the switch-over"
          subtitle="Without it, the source keeps them as a safety copy"
          isSelected={deleteSource}
          onChange={(on) => change(() => setDeleteSource(on))}
        />
        <CheckRow title={MIRROR_OPTION_LABEL} subtitle="Allows a destination that holds objects" isSelected={mirror} onChange={(on) => change(() => setMirror(on))} />
      </BoxedGroup>
      {mirror && <Callout>Objects in the destination bucket that the source does not hold are deleted before the switch-over. Each delete is in the audit log</Callout>}
      <p className="next-dialog-note">{`${whileMigratingText(bucket.readOnly)}. A stop or a failure before the switch-over deletes the copies on the target, and the bucket stays where it is`}</p>
      <DialogStatus busy={busy} busyText="Starting the migration…" error={error} />
    </ActionDialog>
  );
}
