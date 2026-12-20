import { useId, useMemo, useRef, useState } from 'react';
import { ActionDialog } from '../kit/ActionDialog';
import { ActionRow, BoxedGroup, EntryRow, PropertyRow } from '../kit/BoxedList';
import { IconButton } from '../kit/Button';
import { StatusText } from '../kit/Status';
import { precheckUpload, type UploadLimits } from '../uploadPrecheck';
import { NOTHING_STAGED, STAGED_ROWS_SHOWN, stagedHeadline, stagedId, stagedRows, withStaged, type Staged } from '../uploadOutcome';
import { useFolderSuggestions } from '../useFolderSuggestions';
import { formatBytes } from '../utils';
import { uploadActionLabel, uploadFolder, uploadFolderCaption } from './uploadsView';

/**
 * Upload…: pick files or a whole folder, set the destination folder, review the list, then press
 * Upload. The dialog only stages; `onUpload` runs the one upload path (pre-check, name check, queue).
 */
export default function UploadDialog({ bucket, folder, limits, canWriteAt, onClose, onUpload }: {
  bucket: string;
  /** The folder on screen: the destination to start with ('' or ends with '/'). */
  folder: string;
  limits: UploadLimits;
  canWriteAt: (folder: string) => boolean;
  onClose: () => void;
  /** Every staged file (the pre-check refuses its share) and the destination folder; the page closes the dialog, or keeps it with its list when the user goes back. */
  onUpload: (files: File[], folder: string) => Promise<void>;
}) {
  const note = useId();
  const [text, setText] = useState(folder);
  const [busy, setBusy] = useState(false);
  const [staged, setStaged] = useState<Staged>(NOTHING_STAGED);
  const files = useRef<HTMLInputElement>(null);
  const tree = useRef<HTMLInputElement>(null);
  const suggestions = useFolderSuggestions(bucket, text);
  const destination = uploadFolder(text, bucket, canWriteAt);
  const check = useMemo(() => precheckUpload(staged.files, limits), [staged.files, limits]);
  const rows = stagedRows(staged.files, check.refused);
  const ready = check.accepted.length;
  const stage = (added: File[]) => setStaged((prev) => withStaged(prev, added));
  const unstage = (file: File) => setStaged((prev) => ({ ...prev, files: prev.files.filter((f) => f !== file) }));
  const upload = async () => {
    setBusy(true);
    try {
      await onUpload(staged.files, destination.folder);
    } finally {
      setBusy(false);
    }
  };
  const pick = (input: HTMLInputElement) => {
    if (input.files?.length) stage(Array.from(input.files));
    input.value = '';
  };

  return (
    <ActionDialog
      title="Upload Files"
      onEscape={onClose}
      cancel={{ label: 'Cancel', onPress: onClose }}
      action={{ label: uploadActionLabel(ready), onPress: () => void upload(), isDisabled: ready === 0 || destination.error !== null, isPending: busy }}
    >
      <BoxedGroup
        title="Destination"
        captionId={note}
        caption={destination.error ? <StatusText tone="bad">{destination.error}</StatusText> : uploadFolderCaption(bucket, destination.folder)}
      >
        <EntryRow label="Folder" mono placeholder="Bucket root" value={text} onChange={setText} suggestions={suggestions} describedBy={note} isInvalid={destination.error !== null} />
      </BoxedGroup>

      <BoxedGroup
        title="Files"
        caption={
          rows.length === 0
            ? 'Nothing is uploaded until you press Upload'
            : ready === 0
              ? 'Remove the refused files from the list, or free space in the bucket and add them again'
              : stagedHeadline(rows)
        }
      >
        <ActionRow label="Select Files…" icon="file" onPress={() => files.current?.click()} />
        <ActionRow label="Select Folder…" icon="folder" onPress={() => tree.current?.click()} />
        {rows.length > 0 && (
          <div className="next-upload-list">
            {rows.slice(0, STAGED_ROWS_SHOWN).map((r) => (
              <PropertyRow
                key={stagedId(r.file)}
                label={r.path}
                mono
                below={r.state === 'refused' ? r.reason : staged.replaced.has(r.path) ? 'Replaces the file with the same name in the list' : undefined}
                value={formatBytes(r.file.size)}
                action={<IconButton label={`Remove ${r.path} from the list`} icon="close" onPress={() => unstage(r.file)} />}
              />
            ))}
            {rows.length > STAGED_ROWS_SHOWN && <p className="next-caption">{`And ${(rows.length - STAGED_ROWS_SHOWN).toLocaleString()} more files`}</p>}
          </div>
        )}
      </BoxedGroup>
      <input ref={files} type="file" multiple hidden data-focus-ring="parent" onChange={(e) => pick(e.target)} />
      <input ref={tree} type="file" multiple hidden data-focus-ring="parent" {...({ webkitdirectory: '', directory: '' } as React.InputHTMLAttributes<HTMLInputElement>)} onChange={(e) => pick(e.target)} />
    </ActionDialog>
  );
}
