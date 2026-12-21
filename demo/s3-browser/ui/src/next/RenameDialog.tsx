import { useId, useState } from 'react';
import { transferJobs, TRANSFER_POLL_MS } from '../browser/transferJobs';
import { runTransferJob } from '../bulkTransfer';
import { ActionDialog } from '../kit/ActionDialog';
import { BoxedGroup, EntryRow } from '../kit/BoxedList';
import { StatusText } from '../kit/Status';
import { useTouched } from '../kit/useTouched';
import { getFileName } from '../utils';
import { Callout, DialogStatus } from './DialogParts';
import { failureText } from './errorText';
import { nameState } from '../objectExists';
import { caseOnlyRename, folderOf, renameNameError, renameResult, stemEnd } from './rename';
import { fieldSentence } from './usersView';

/**
 * Rename of one object in its folder: a one-item move job with
 * `no_overwrite`. A name that is taken asks first, in this dialog; a failure
 * keeps the dialog, the name and the cause (the source stays).
 */
export default function RenameDialog({ bucket, objectKey, canList, canRead, onClose, onRenamed, onFailure }: {
  bucket: string;
  objectKey: string;
  /** Whether the account may list the new name (else the check asks the object itself). */
  canList: (key: string) => boolean;
  /** Whether the account may read the new name (else a HEAD of it is a sure 403). */
  canRead: (key: string) => boolean;
  onClose: () => void;
  onRenamed: (newKey: string, name: string) => void;
  /** A failure the dialog cannot show (an expired session): true when handled elsewhere. */
  onFailure: (e: unknown) => boolean;
}) {
  const note = useId();
  const warning = useId();
  const oldName = getFileName(objectKey);
  const [name, setName] = useState(oldName);
  const { touch, shown } = useTouched<'name'>();
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  // The name that is taken: the action replaces it after the user saw the warning.
  const [taken, setTaken] = useState<string | null>(null);
  const problem = renameNameError(name, objectKey);
  const nameError = shown('name', problem ?? undefined);
  const folder = folderOf(objectKey);
  const newKey = folder + name;
  const replace = taken === name;
  // The stem is selected, so typing keeps the extension.
  const [initialSelection] = useState<[number, number]>(() => [0, stemEnd(oldName)]);

  const rename = async () => {
    if (busy || problem) return;
    setBusy(true);
    setError(null);
    try {
      // A refused check is "unknown": the move job (no_overwrite) decides.
      if (!replace && (await nameState(newKey, bucket, canList(newKey), canRead(newKey))) === 'taken') {
        setBusy(false);
        // On a case-insensitive storage the "other" object is this one: a replace would delete it.
        if (caseOnlyRename(objectKey, newKey)) setError(`“${name}” already exists, or this storage does not tell names apart by case. Rename the object to another name first`);
        else setTaken(name);
        return;
      }
      const outcome = await runTransferJob(
        'move',
        [{ source: objectKey, relative: name }],
        { sourceBucket: bucket, destBucket: bucket, destPrefix: folder },
        replace ? new Set([objectKey]) : new Set(),
        transferJobs,
        { pollMs: TRANSFER_POLL_MS },
      );
      const result = renameResult(outcome, oldName, name);
      if (result.kind === 'renamed') return onRenamed(newKey, name);
      setBusy(false);
      if (result.kind === 'exists') setTaken(name);
      else setError(result.message);
    } catch (e) {
      setBusy(false);
      if (!onFailure(e)) setError(fieldSentence(failureText(e, `“${oldName}” was not renamed`)));
    }
  };

  return (
    <ActionDialog
      title="Rename"
      target={{ kind: 'Object', name: objectKey }}
      onEscape={onClose}
      cancel={{ label: 'Cancel', onPress: onClose }}
      action={{ label: replace ? 'Replace Object' : 'Rename', variant: replace ? 'destructive' : 'suggested', onPress: () => void rename(), isDisabled: Boolean(problem), isPending: busy }}
      describedBy={replace ? warning : undefined}
    >
      <BoxedGroup captionId={note} caption={nameError ? <StatusText tone="bad">{nameError}</StatusText> : `In ${bucket}/${folder}`}>
        <EntryRow
          label="Name"
          mono
          autoFocus
          isRequired
          value={name}
          onChange={(v) => {
            setName(v);
            touch('name');
            setError(null);
          }}
          onBlur={() => touch('name')}
          describedBy={note}
          isInvalid={Boolean(nameError)}
          initialSelection={initialSelection}
        />
      </BoxedGroup>
      {replace && <Callout id={warning}>{`An object named “${name}” already exists here. Rename replaces it`}</Callout>}
      <DialogStatus busy={busy} busyText="Renaming…" error={error} />
    </ActionDialog>
  );
}
