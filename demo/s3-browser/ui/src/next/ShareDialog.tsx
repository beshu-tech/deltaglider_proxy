import { useId, useState } from 'react';
import { ActionDialog } from '../kit/ActionDialog';
import { BoxedGroup, EntryRow, RadioRows, SelectRow } from '../kit/BoxedList';
import { StatusText } from '../kit/Status';
import { useTouched } from '../kit/useTouched';
import { getPresignedUrl } from '../s3client';
import { writeClipboard } from '../useCopyToClipboard';
import { getFileName } from '../utils';
import { DialogStatus } from './DialogParts';
import { failureText } from './errorText';
import { SHARE_LIFETIMES, SHARE_UNITS, shareExpiry, shareSeconds, type ShareLifetime, type ShareUnit } from './shareLinks';
import { fieldSentence } from './usersView';

/**
 * Share Link: how long a presigned link to one object works, the exact time
 * it stops, and Copy Link. The row menu and the details pane open this one dialog.
 */
export default function ShareDialog({ bucket, objectKey, onClose, onCopied }: {
  bucket: string;
  objectKey: string;
  onClose: () => void;
  /** The link is on the clipboard; `expiry` is when it stops working. */
  onCopied: (expiry: string) => void;
}) {
  const note = useId();
  const [lifetime, setLifetime] = useState<ShareLifetime>('24h');
  const [amount, setAmount] = useState('1');
  const [unit, setUnit] = useState<ShareUnit>('hours');
  const { touch, shown } = useTouched<'amount'>();
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const picked = shareSeconds(lifetime, amount, unit);
  const amountError = lifetime === 'custom' && 'error' in picked ? shown('amount', picked.error) : undefined;
  const name = getFileName(objectKey);

  const copy = async () => {
    if (busy || !('seconds' in picked)) return;
    setBusy(true);
    setError(null);
    try {
      const url = await getPresignedUrl(objectKey, bucket, picked.seconds);
      // The expiry counts from the signing time.
      const expiry = shareExpiry(new Date(), picked.seconds);
      await writeClipboard(url);
      onCopied(expiry);
    } catch (e) {
      setError(fieldSentence(failureText(e, 'The proxy cannot sign a link')));
      setBusy(false);
    }
  };

  return (
    <ActionDialog
      title="Share Link"
      onEscape={onClose}
      cancel={{ label: 'Cancel', onPress: onClose }}
      action={{ label: 'Copy Link', onPress: () => void copy(), isDisabled: !('seconds' in picked), isPending: busy }}
      describedBy={note}
    >
      <section className="kit-group">
        <h3 className="kit-group__title">Link Works For</h3>
        <RadioRows label="Link Works For" value={lifetime} autoFocus onChange={(v) => { setLifetime(v); setError(null); }} options={SHARE_LIFETIMES.map((l) => ({ value: l.value, label: l.label }))} />
        {lifetime !== 'custom' && (
          <p id={note} className="kit-group__caption">
            {'seconds' in picked ? `Anyone with the link can download “${name}” until ${shareExpiry(new Date(), picked.seconds)}` : ''}
          </p>
        )}
      </section>
      {lifetime === 'custom' && (
        <BoxedGroup
          title="Custom Time"
          captionId={note}
          caption={
            amountError ? (
              <StatusText tone="bad">{amountError}</StatusText>
            ) : 'seconds' in picked ? (
              `Anyone with the link can download “${name}” until ${shareExpiry(new Date(), picked.seconds)}`
            ) : (
              'From 1 second to 7 days'
            )
          }
        >
          <EntryRow
            label="Duration"
            value={amount}
            onChange={(v) => { setAmount(v); touch('amount'); setError(null); }}
            onBlur={() => touch('amount')}
            describedBy={note}
            isInvalid={Boolean(amountError)}
            isRequired
          />
          <SelectRow title="Unit" value={unit} onChange={(v) => { setUnit(v); touch('amount'); setError(null); }} options={[...SHARE_UNITS]} />
        </BoxedGroup>
      )}
      <DialogStatus busy={busy} busyText="Signing the link…" error={error} />
    </ActionDialog>
  );
}
