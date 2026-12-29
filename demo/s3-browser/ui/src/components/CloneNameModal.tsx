import { useState } from 'react';
import { Checkbox, Input, Typography } from 'antd';
import { GuardedModal } from './GuardedModal';
import { cloneNameProblem, IAM_NAME_HELP, suggestCopyName } from '../userName';
import FormLabel from './FormLabel';

const { Text } = Typography;

interface Props {
  noun: 'user' | 'group';
  /** The name of the source; the copy starts as `<name>-copy`. */
  source: string;
  /** Names in use: a copy cannot take one. */
  existing: readonly string[];
  /** Groups only: the member count; the user chooses to copy them. */
  members?: number;
  /** Resolves null when the copy was made (the caller closes the dialog), else the refusal line: the dialog stays with the typed name. */
  onConfirm: (name: string, copyMembers: boolean) => Promise<string | null>;
  onCancel: () => void;
}

/** Duplicate asks for the name first: nothing is created (a user gets live credentials) until it is confirmed. */
export default function CloneNameModal({ noun, source, existing, members = 0, onConfirm, onCancel }: Props) {
  const [name, setName] = useState(() => suggestCopyName(source, existing));
  const [copyMembers, setCopyMembers] = useState(false);
  const [busy, setBusy] = useState(false);
  const [refusal, setRefusal] = useState<string | null>(null);
  const problem = cloneNameProblem(name, noun, existing);
  const submit = () => {
    if (problem || busy) return;
    setBusy(true);
    setRefusal(null);
    void onConfirm(name, copyMembers)
      .then(setRefusal)
      .finally(() => setBusy(false));
  };
  return (
    <GuardedModal
      open
      title={`Duplicate ${noun} ${source}`}
      okText={`Duplicate ${noun}`}
      okButtonProps={{ disabled: problem !== null, loading: busy }}
      cancelButtonProps={{ disabled: busy }}
      onOk={submit}
      onCancel={onCancel}
      busy={busy}
      destroyOnHidden
    >
      <FormLabel text="Name of the copy" htmlFor="clone-name" />
      <Input
        id="clone-name"
        autoFocus
        value={name}
        status={problem ? 'error' : undefined}
        aria-invalid={problem ? true : undefined}
        aria-describedby="clone-name-note"
        onChange={(e) => setName(e.target.value)}
        onPressEnter={submit}
        onFocus={(e) => e.currentTarget.select()}
      />
      <Text id="clone-name-note" type={problem ? 'danger' : 'secondary'} style={{ display: 'block', fontSize: 12, marginTop: 4 }}>
        {problem ?? IAM_NAME_HELP}
      </Text>
      {refusal && (
        <Text id="clone-refusal" type="danger" role="alert" style={{ display: 'block', fontSize: 12, marginTop: 8 }}>
          {refusal}
        </Text>
      )}
      {noun === 'user' && (
        <Text type="secondary" style={{ display: 'block', fontSize: 12, marginTop: 8 }}>
          The copy gets new credentials and the same permissions and groups.
        </Text>
      )}
      {noun === 'group' && members > 0 && (
        <Checkbox checked={copyMembers} onChange={(e) => setCopyMembers(e.target.checked)} style={{ marginTop: 12 }}>
          {`Copy the ${members} member${members === 1 ? '' : 's'} into the new group`}
        </Checkbox>
      )}
    </GuardedModal>
  );
}
