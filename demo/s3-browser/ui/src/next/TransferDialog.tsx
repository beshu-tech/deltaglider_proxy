import { useId, useState } from 'react';
import { Dialog } from '../kit/Dialog';
import { transferActionLabel } from './objectsView';

/** Where a copy or move goes: a bucket and a folder in it (the current one first). */
export default function TransferDialog({ action, rows, buckets, bucket, prefix, onCancel, onConfirm }: {
  action: 'copy' | 'move';
  rows: number;
  buckets: string[];
  bucket: string;
  prefix: string;
  onCancel: () => void;
  onConfirm: (destBucket: string, destPrefix: string) => void;
}) {
  const [dest, setDest] = useState(bucket);
  const [folder, setFolder] = useState(prefix);
  const bucketId = useId();
  const folderId = useId();
  const normalized = folder.trim() === '' ? '' : `${folder.trim().replace(/^\/+|\/+$/g, '')}/`;
  return (
    <Dialog
      isOpen
      role="dialog"
      title={action === 'copy' ? 'Copy To' : 'Move To'}
      actionLabel={transferActionLabel(action, rows)}
      onCancel={onCancel}
      onAction={() => onConfirm(dest, normalized)}
      isActionDisabled={!dest}
    >
      <label className="kit-field" htmlFor={bucketId}>
        Bucket
        <select id={bucketId} className="kit-field__control" value={dest} onChange={(e) => setDest(e.target.value)}>
          {buckets.map((b) => (
            <option key={b} value={b}>
              {b}
            </option>
          ))}
        </select>
      </label>
      <label className="kit-field" htmlFor={folderId}>
        Folder
        <input
          id={folderId}
          className="kit-field__control kit-mono"
          value={folder}
          placeholder="Bucket root"
          autoComplete="off"
          spellCheck={false}
          onChange={(e) => setFolder(e.target.value)}
        />
      </label>
      <p>An object that already exists there is never replaced without a question</p>
    </Dialog>
  );
}
