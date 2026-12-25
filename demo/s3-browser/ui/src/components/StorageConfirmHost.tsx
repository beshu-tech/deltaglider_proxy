// The classic interface's answer to a write that names storage rows: tick every row, then the write is sent again.
import { useEffect } from 'react';
import { Checkbox, Typography } from 'antd';
import { Modal } from './Modal';
import { Z } from '../theme';
import { downgradeSentence } from '../encryptionDowngrade';
import { storageChangeSentence, storageGroupCaption, storageGroupTitle } from '../storageChange';
import { useStorageAskHost } from '../useStorageAskHost';

const { Text } = Typography;

export function StorageConfirmHost() {
  const host = useStorageAskHost();
  const { ask } = host;
  // A confirm that waits on the write is done: its answer is given, and the ticks are the only open question.
  useEffect(() => {
    if (ask) Modal.destroyRunning();
  }, [ask]);
  return (
    <Modal
      open={ask !== null}
      zIndex={Z.storageAsk}
      title={storageGroupTitle(ask?.rows ?? [])}
      okText="Apply"
      okButtonProps={{ danger: true, disabled: !host.allTicked }}
      onOk={host.apply}
      onCancel={host.cancel}
      destroyOnHidden
    >
      {ask && (
        <div role="group" aria-label={storageGroupTitle(ask.rows)} style={{ display: 'flex', flexDirection: 'column', gap: 8 }}>
          <Text>{storageGroupCaption(ask.rows)}.</Text>
          {ask.rows.map((r) => (
            <Checkbox key={r.token} checked={host.isTicked(r.token)} onChange={(e) => host.toggle(r.token, e.target.checked)}>
              {storageChangeSentence(r)}
            </Checkbox>
          ))}
          {ask.downgrades.map((d) => (
            <Checkbox key={d.subject} checked={host.isDowngradeTicked(d.subject)} onChange={(e) => host.toggleDowngrade(d.subject, e.target.checked)}>
              {downgradeSentence(d)}
            </Checkbox>
          ))}
        </div>
      )}
    </Modal>
  );
}
