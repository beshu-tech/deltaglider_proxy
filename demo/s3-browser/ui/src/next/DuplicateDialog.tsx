import { useId, useState } from 'react';
import { cloneNameProblem, IAM_NAME_HELP, suggestCopyName } from '../userName';
import { ActionDialog } from '../kit/ActionDialog';
import { BoxedGroup, CheckRow, EntryRow } from '../kit/BoxedList';
import { StatusText } from '../kit/Status';
import { useTouched } from '../kit/useTouched';
import { DialogStatus, Note } from './DialogParts';
import { fieldSentence } from './usersView';

/**
 * Duplicate User or Duplicate Group: the name first, because nothing is created (a user gets live
 * credentials) before it is confirmed. The rule of the name is `cloneNameProblem`, the one of the classic
 * dialog. `onConfirm` resolves to null when done (the caller closes the dialog), else to what went wrong.
 */
export function DuplicateDialog({ noun, source, existing, members = 0, onConfirm, onCancel }: {
  noun: 'user' | 'group';
  source: string;
  /** The names in use: a copy cannot take one. */
  existing: readonly string[];
  /** Groups only: the member count; the user chooses to copy them. */
  members?: number;
  onConfirm: (name: string, copyMembers: boolean) => Promise<string | null>;
  onCancel: () => void;
}) {
  const note = useId();
  const [suggested] = useState(() => suggestCopyName(source, existing));
  const [name, setName] = useState(suggested);
  const [copyMembers, setCopyMembers] = useState(false);
  const { touch, shown } = useTouched<'name'>();
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const problem = cloneNameProblem(name, noun, existing);
  const submit = async () => {
    if (problem || busy) return;
    setBusy(true);
    setError(null);
    const failed = await onConfirm(name, copyMembers);
    setBusy(false);
    setError(failed);
  };
  const nameError = shown('name', problem ? fieldSentence(problem) : undefined);
  const Noun = noun === 'user' ? 'User' : 'Group';
  return (
    <ActionDialog
      title={`Duplicate ${Noun} ${source}`}
      onEscape={onCancel}
      cancel={{ label: 'Cancel', onPress: onCancel }}
      action={{ label: `Duplicate ${Noun}`, onPress: () => void submit(), isDisabled: problem !== null, isPending: busy }}
    >
      <BoxedGroup captionId={note} caption={nameError ? <StatusText tone="bad">{nameError}</StatusText> : fieldSentence(IAM_NAME_HELP)}>
        <EntryRow
          label="Name of the Copy"
          mono
          autoFocus
          isRequired
          value={name}
          initialSelection={[0, suggested.length]}
          onChange={(v) => {
            setName(v);
            touch('name');
            setError(null);
          }}
          describedBy={note}
          isInvalid={Boolean(nameError)}
        />
      </BoxedGroup>
      {noun === 'user' && <Note>The copy gets new credentials and the same permissions and groups</Note>}
      {noun === 'group' && (
        <>
          <Note>The copy gets the same rules</Note>
          {members > 0 && (
            <BoxedGroup>
              <CheckRow title={`Copy the ${members} member${members === 1 ? '' : 's'} into the new group`} isSelected={copyMembers} onChange={setCopyMembers} />
            </BoxedGroup>
          )}
        </>
      )}
      <DialogStatus busy={busy} busyText={`Duplicating the ${noun}…`} error={error} />
    </ActionDialog>
  );
}
