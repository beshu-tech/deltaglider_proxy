import { useQueryClient } from '@tanstack/react-query';
import { useRef, useState } from 'react';
import { startReencrypt, type EffectiveEncryption } from '../adminApi';
import { describeBucketEncryption, manualReencryptTransition } from '../bucketEncryption';
import { isSessionExpired } from '../errorHandling';
import { qk } from '../queries/keys';
import { ActionDialog } from '../kit/ActionDialog';
import { BoxedGroup, PropertyRow } from '../kit/BoxedList';
import { reencryptChangeText, reencryptRefusalText, reencryptWhileText } from './bucketJobsView';
import { DialogStatus } from './DialogParts';
import { failureText } from './errorText';
import { fieldSentence } from './usersView';

/**
 * Re-Encrypt Bucket: the classic one-bucket request (startReencrypt with
 * this bucket only, no options). A refusal names its reason in the dialog.
 */
export function ReencryptDialog({ bucket, effective, onClose, onStarted, onSessionExpired }: {
  bucket: string;
  effective: EffectiveEncryption;
  onClose: () => void;
  onStarted: () => Promise<void> | void;
  onSessionExpired: () => void;
}) {
  const qc = useQueryClient();
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  // A second Enter or press while the request runs sends nothing.
  const sending = useRef(false);
  const transition = manualReencryptTransition(effective);

  const submit = async () => {
    if (sending.current) return;
    sending.current = true;
    setBusy(true);
    setError(null);
    try {
      const res = await startReencrypt([bucket]);
      // A partial answer may start nothing; the jobs list shows what the server holds either way.
      await qc.invalidateQueries({ queryKey: qk.jobs.all() });
      if (res.started.some((s) => s.bucket === bucket)) {
        await onStarted();
        return;
      }
      const reason = res.errors.find((e) => e.bucket === bucket)?.error;
      setError(reencryptRefusalText(reason));
    } catch (e) {
      if (isSessionExpired(e)) onSessionExpired();
      else setError(fieldSentence(failureText(e, 'The proxy did not start the re-encryption')));
    }
    sending.current = false;
    setBusy(false);
  };

  return (
    <ActionDialog
      title={`Re-Encrypt Bucket ${bucket}`}
      onEscape={onClose}
      cancel={{ label: 'Cancel', onPress: onClose }}
      action={{ label: 'Re-Encrypt Bucket', onPress: () => void submit(), isPending: busy }}
    >
      <BoxedGroup title="What Changes" caption="A background job rewrites each object that is not stored under this setting. It skips objects that match, and it goes on after a restart">
        <PropertyRow label="Encryption" value={describeBucketEncryption(effective).label} below={reencryptChangeText(transition)} />
      </BoxedGroup>
      <p className="next-dialog-note">{reencryptWhileText(transition)}</p>
      <DialogStatus busy={busy} busyText="Starting the re-encryption…" error={error} />
    </ActionDialog>
  );
}
