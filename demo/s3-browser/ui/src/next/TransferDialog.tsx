import { useId, useState } from 'react';
import { ActionDialog } from '../kit/ActionDialog';
import { BoxedGroup, EntryRow, SelectRow } from '../kit/BoxedList';
import { destinationInsideSelectedFolder } from '../components/destPrefix';
import type { RowKey } from '../rowKey';
import { DialogStatus } from './DialogParts';
import { transferActionLabel, type SelectionCount } from './objectsView';

/**
 * Where a copy or move goes: a bucket and a folder in it (the current one first). The dialog stays
 * while the run goes, shows its progress, and keeps the form with the reason when it fails.
 */
export default function TransferDialog({ action, selection, selectionKeys, buckets, bucket, prefix, progress, onCancel, onStop, onConfirm }: {
  action: 'copy' | 'move';
  selection: SelectionCount;
  /** The rows that go: a folder cannot go into itself. */
  selectionKeys: Iterable<RowKey>;
  buckets: string[];
  bucket: string;
  prefix: string;
  /** The progress of the run, in words; none before it reports. */
  progress?: string;
  onCancel: () => void;
  /** Stops the run after the page in flight. */
  onStop: () => void;
  /** Runs; resolves to null when done (the caller closes the dialog), else to what went wrong. */
  onConfirm: (destBucket: string, destPrefix: string) => Promise<string | null>;
}) {
  const [dest, setDest] = useState(bucket);
  const [folder, setFolder] = useState(prefix);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const note = useId();
  const normalized = folder.trim() === '' ? '' : `${folder.trim().replace(/^\/+|\/+$/g, '')}/`;
  const inside = destinationInsideSelectedFolder(bucket, selectionKeys, dest, folder);
  const run = async () => {
    if (busy || !dest || inside !== null) return;
    setBusy(true);
    setError(null);
    const message = await onConfirm(dest, normalized);
    setBusy(false);
    setError(message);
  };
  return (
    <ActionDialog
      title={action === 'copy' ? 'Copy To' : 'Move To'}
      onEscape={busy ? onStop : onCancel}
      escapeKeepsInput={busy}
      cancel={busy ? { label: 'Stop', onPress: onStop } : { label: 'Cancel', onPress: onCancel }}
      action={{ label: transferActionLabel(action, selection), onPress: () => void run(), isDisabled: !dest || inside !== null, isPending: busy }}
    >
      <BoxedGroup title="Destination" captionId={note} caption="An object that already exists there is never replaced without a question">
        <SelectRow title="Bucket" value={dest} onChange={setDest} autoFocus options={buckets.map((b) => ({ value: b, label: b }))} />
        <EntryRow label="Folder" mono placeholder="Bucket root" value={folder} onChange={setFolder} describedBy={note} />
      </BoxedGroup>
      <DialogStatus busy={busy} busyText={progress ?? (action === 'copy' ? 'Copying…' : 'Moving…')} error={error ?? (inside === null ? null : `The destination is inside ${inside}, which you selected. A folder cannot go into itself`)} />
    </ActionDialog>
  );
}
