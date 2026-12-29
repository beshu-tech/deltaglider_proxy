import { useId, useState } from 'react';
import type { IamGroup, IamUser } from '../adminApi';
import { isSessionExpired } from '../errorHandling';
import { IAM_NAME_HELP } from '../userName';
import { ActionDialog } from '../kit/ActionDialog';
import { BoxedGroup, CheckRows, EntryRow } from '../kit/BoxedList';
import { StatusText } from '../kit/Status';
import { useTouched } from '../kit/useTouched';
import { failureSentence } from './errorText';
import { DialogStatus, Note, StaleTicks } from './DialogParts';
import { useRowTicks } from './rowTicks';
import type { StaleRow } from '../queries/rowWrites';
import type { Tick } from './settingWrite';
import { createGroupRequest, newGroupErrors, renameError, type NewGroupForm } from './groupsView';
import { fieldSentence } from './usersView';

/** The sentence of a failed dialog write, or null after a session expiry (the app signs in again). */
function dialogError(e: unknown, fallback: string, onSessionExpired: () => void): string | null {
  if (!isSessionExpired(e)) return failureSentence(e, fallback);
  onSessionExpired();
  return null;
}

/** New Group: a name and a description. The rules and the members come after, on the group page. */
export function NewGroupDialog({ groups, create, onClose, onSessionExpired }: {
  groups: IamGroup[];
  create: (req: ReturnType<typeof createGroupRequest>) => Promise<void>;
  onClose: () => void;
  onSessionExpired: () => void;
}) {
  const [form, setForm] = useState<NewGroupForm>({ name: '', description: '' });
  const { touch, shown } = useTouched<keyof NewGroupForm>();
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const errors = newGroupErrors(form, groups);
  const valid = Object.keys(errors).length === 0;
  const set = (k: keyof NewGroupForm) => (v: string) => {
    setForm((f) => ({ ...f, [k]: v }));
    touch(k);
    setError(null);
  };
  const submit = async () => {
    if (!valid || busy) return;
    setBusy(true);
    setError(null);
    try {
      await create(createGroupRequest(form));
    } catch (e) {
      setError(dialogError(e, 'The proxy did not create the group', onSessionExpired));
      setBusy(false);
    }
  };
  const nameError = shown('name', errors.name);
  return (
    <ActionDialog
      title="New Group"
      onEscape={onClose}
      cancel={{ label: 'Cancel', onPress: onClose }}
      action={{ label: 'Create Group', onPress: () => void submit(), isDisabled: !valid, isPending: busy }}
    >
      <BoxedGroup>
        <EntryRow label="Name" help={nameError ? <StatusText tone="bad">{nameError}</StatusText> : shown('name', 'touched') ? <StatusText tone="ok">Name is available</StatusText> : fieldSentence(IAM_NAME_HELP)} mono autoFocus isRequired placeholder="developers" value={form.name} onChange={set('name')} onBlur={() => touch('name')} isInvalid={Boolean(nameError)} />
        <EntryRow label="Description" value={form.description} onChange={set('description')} placeholder="Build and release team" />
      </BoxedGroup>
      <Note>Add rules and members on the group page</Note>
      <DialogStatus busy={busy} busyText="Creating the group…" error={error} />
    </ActionDialog>
  );
}

/** Rename Group: the page moves to the new name. */
export function RenameGroupDialog({ group, stale, groups, rename, onClose, onSessionExpired }: {
  group: IamGroup;
  /** The name that another admin set too: it needs a tick before Rename. */
  stale?: StaleRow<IamGroup>;
  groups: IamGroup[];
  rename: (name: string, accept: Tick[]) => Promise<void>;
  onClose: () => void;
  onSessionExpired: () => void;
}) {
  const note = useId();
  const [name, setName] = useState(group.name);
  const { touch, shown } = useTouched<'name'>();
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const problem = renameError(name, group, groups);
  const ticks = useRowTicks(stale?.conflicts, group);
  const submit = async () => {
    if (problem || busy) return;
    setBusy(true);
    setError(null);
    try {
      await rename(name.trim(), ticks.ticks);
    } catch (e) {
      setError(dialogError(e, 'The proxy did not rename the group', onSessionExpired));
      setBusy(false);
    }
  };
  const nameError = problem === 'Enter a new name' ? undefined : shown('name', problem ?? undefined);
  return (
    <ActionDialog
      title={`Rename Group ${group.name}`}
      onEscape={onClose}
      cancel={{ label: 'Cancel', onPress: onClose }}
      action={{ label: 'Rename', onPress: () => void submit(), isDisabled: problem !== null || ticks.waits, isPending: busy }}
    >
      <BoxedGroup captionId={note} caption={nameError ? <StatusText tone="bad">{nameError}</StatusText> : 'Members keep the rules of the group'}>
        <EntryRow
          label="Name"
          mono
          autoFocus
          isRequired
          value={name}
          initialSelection={[0, group.name.length]}
          onChange={(v) => {
            setName(v);
            touch('name');
            setError(null);
          }}
          describedBy={note}
          isInvalid={Boolean(nameError)}
        />
      </BoxedGroup>
      <StaleTicks conflicts={ticks.list} ticked={ticks.ticked} onChange={ticks.setTicked} />
      <DialogStatus busy={busy} busyText="Renaming the group…" error={error} />
    </ActionDialog>
  );
}

/** Add Members: one or more of the users who are not in the group, in one request. */
export function AddMembersDialog({ group, users, add, onClose, onSessionExpired }: {
  group: IamGroup;
  users: IamUser[];
  add: (ids: number[]) => Promise<void>;
  onClose: () => void;
  onSessionExpired: () => void;
}) {
  const labelId = useId();
  const [chosen, setChosen] = useState<string[]>([]);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const submit = async () => {
    if (chosen.length === 0 || busy) return;
    setBusy(true);
    setError(null);
    try {
      await add(chosen.map(Number));
    } catch (e) {
      setError(dialogError(e, 'The proxy did not add the members', onSessionExpired));
      setBusy(false);
    }
  };
  return (
    <ActionDialog
      title={`Add Members to ${group.name}`}
      onEscape={onClose}
      cancel={{ label: 'Cancel', onPress: onClose }}
      action={{ label: chosen.length > 1 ? `Add ${chosen.length} Members` : 'Add Member', onPress: () => void submit(), isDisabled: chosen.length === 0, isPending: busy }}
    >
      <section className="kit-group">
        <h3 id={labelId} className="kit-group__title">Users</h3>
        <CheckRows
          labelledBy={labelId}
          value={chosen}
          onChange={(v) => {
            setChosen(v);
            setError(null);
          }}
          options={users.map((u) => ({ value: String(u.id), label: u.name, subtitle: u.enabled ? undefined : 'Disabled' }))}
        />
        <p className="kit-group__caption">The members get the rules of the group at once</p>
      </section>
      <DialogStatus busy={busy} busyText="Adding the members…" error={error} />
    </ActionDialog>
  );
}
