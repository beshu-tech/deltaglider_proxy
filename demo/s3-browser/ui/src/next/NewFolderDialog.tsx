import { useId, useState } from 'react';
import { ActionDialog } from '../kit/ActionDialog';
import { BoxedGroup, EntryRow } from '../kit/BoxedList';
import { StatusText } from '../kit/Status';
import { useTouched } from '../kit/useTouched';
import { createFolderMarker } from '../s3client';
import { DialogStatus } from './DialogParts';
import { failureText } from './errorText';
import { folderNameError } from './objectsView';
import { fieldSentence } from './usersView';

/**
 * New Folder: a name, then Create Folder stores the folder's marker object
 * (`name/`), so the folder exists while it is empty.
 */
export default function NewFolderDialog({ bucket, prefix, folders, onClose, onCreated, onFailure }: {
  bucket: string;
  prefix: string;
  /** The folder prefixes listed here (a taken name is refused before any request). */
  folders: string[];
  onClose: () => void;
  /** The marker is stored: `folder` is the new prefix (ends with `/`). */
  onCreated: (folder: string, name: string) => void;
  /** A failure the dialog cannot show (an expired session): true when handled elsewhere. */
  onFailure: (e: unknown) => boolean;
}) {
  const note = useId();
  const [name, setName] = useState('');
  const { touch, shown } = useTouched<'name'>();
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const problem = folderNameError(name, prefix, folders);
  const nameError = shown('name', problem ?? undefined);

  const create = async () => {
    if (busy || problem) return;
    setBusy(true);
    setError(null);
    const folder = `${prefix}${name}/`;
    try {
      await createFolderMarker(folder, bucket);
      onCreated(folder, name);
    } catch (e) {
      setBusy(false);
      if (!onFailure(e)) setError(fieldSentence(failureText(e, 'The proxy did not create the folder')));
    }
  };

  return (
    <ActionDialog
      title="New Folder"
      onEscape={onClose}
      cancel={{ label: 'Cancel', onPress: onClose }}
      action={{ label: 'Create Folder', onPress: () => void create(), isDisabled: Boolean(problem), isPending: busy }}
    >
      <BoxedGroup
        captionId={note}
        caption={nameError ? <StatusText tone="bad">{nameError}</StatusText> : `The folder goes in ${bucket}/${prefix}`}
      >
        <EntryRow
          label="Name"
          mono
          autoFocus
          isRequired
          placeholder="my-folder"
          value={name}
          onChange={(v) => {
            setName(v);
            touch('name');
            setError(null);
          }}
          onBlur={() => touch('name')}
          describedBy={note}
          isInvalid={Boolean(nameError)}
        />
      </BoxedGroup>
      <DialogStatus busy={busy} busyText="Creating the folder…" error={error} />
    </ActionDialog>
  );
}
