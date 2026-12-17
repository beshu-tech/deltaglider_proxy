import { useState } from 'react';
import { Checkbox, Input, Typography } from 'antd';
import { GuardedModal } from './GuardedModal';
import { IAM_NAME_HELP, iamNameError } from '../userName';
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
  busy?: boolean;
  onConfirm: (name: string, copyMembers: boolean) => void;
  onCancel: () => void;
}

/** The first free `<name>-copy`, `<name>-copy2`, … */
function suggestCopyName(source: string, existing: readonly string[]): string {
  const taken = new Set(existing);
  let n = `${source}-copy`;
  for (let i = 2; taken.has(n); i += 1) n = `${source}-copy${i}`;
  return n;
}

/** Duplicate asks for the name first: nothing is created (a user gets live credentials) until it is confirmed. */
export default function CloneNameModal({ noun, source, existing, members = 0, busy, onConfirm, onCancel }: Props) {
  const [name, setName] = useState(() => suggestCopyName(source, existing));
  const [copyMembers, setCopyMembers] = useState(false);
  const problem = iamNameError(name) ?? (existing.includes(name) ? `A ${noun} named ${name} exists. Choose another name.` : null);
  const submit = () => {
    if (!problem && !busy) onConfirm(name, copyMembers);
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
