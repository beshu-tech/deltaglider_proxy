import { useId, useState } from 'react';
import { ActionDialog } from '../kit/ActionDialog';
import { BoxedGroup, EntryRow, SelectRow } from '../kit/BoxedList';
import { transferActionLabel, type SelectionCount } from './objectsView';

/** Where a copy or move goes: a bucket and a folder in it (the current one first). */
export default function TransferDialog({ action, selection, buckets, bucket, prefix, onCancel, onConfirm }: {
  action: 'copy' | 'move';
  selection: SelectionCount;
  buckets: string[];
  bucket: string;
  prefix: string;
  onCancel: () => void;
  onConfirm: (destBucket: string, destPrefix: string) => void;
}) {
  const [dest, setDest] = useState(bucket);
  const [folder, setFolder] = useState(prefix);
  const note = useId();
  const normalized = folder.trim() === '' ? '' : `${folder.trim().replace(/^\/+|\/+$/g, '')}/`;
  return (
    <ActionDialog
      title={action === 'copy' ? 'Copy To' : 'Move To'}
      onEscape={onCancel}
      cancel={{ label: 'Cancel', onPress: onCancel }}
      action={{ label: transferActionLabel(action, selection), onPress: () => onConfirm(dest, normalized), isDisabled: !dest }}
    >
      <BoxedGroup title="Destination" captionId={note} caption="An object that already exists there is never replaced without a question">
        <SelectRow title="Bucket" value={dest} onChange={setDest} autoFocus options={buckets.map((b) => ({ value: b, label: b }))} />
        <EntryRow label="Folder" mono placeholder="Bucket root" value={folder} onChange={setFolder} describedBy={note} />
      </BoxedGroup>
    </ActionDialog>
  );
}
