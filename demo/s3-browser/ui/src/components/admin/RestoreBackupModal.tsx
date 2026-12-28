import { useState } from 'react';
import { Button, Radio, Space, Typography } from 'antd';
import { Alert } from '../Alert';
import { GuardedModal, GuardedCancel } from '../GuardedModal';
import type { ImportBackupMode, ImportIamMode, ImportNodeSettings } from '../../adminApi';
import { useIamMode } from '../../queries/config';
import { RESTORE_IAM_MODES, RESTORE_MODES, RESTORE_NODE_SETTINGS } from './backupRestore';
import CodeChip from '../CodeChip';

const { Text } = Typography;

interface Props {
  /** The picked zip; the modal is open while it is set. */
  file: File | null;
  onCancel: () => void;
  onRestore: (file: File, mode: ImportBackupMode, iam: ImportIamMode, node: ImportNodeSettings) => void;
}

/**
 * Restore-mode chooser for a Full Backup zip: one list of choices, each with
 * its own description, and a single Restore button. (It used to be five
 * footer buttons — they overflowed the dialog — with three of the four
 * options explained in separate alerts above.)
 */
export default function RestoreBackupModal({ file, onCancel, onRestore }: Props) {
  // Declarative IAM: the IAM-writing restore modes would 403 server-side, so
  // only Config only is offered. An unknown mode (config not loaded) gets the
  // same treatment. No expiry callback here: the page's own panels already
  // route a 401 to sign-in.
  const { iamMode, readOnly: iamWritesOff, loadError: iamLoadError } = useIamMode();
  const iamDeclarative = iamMode === 'declarative';
  const modes = RESTORE_MODES.filter((m) => !m.iam || !iamWritesOff);
  // The pick belongs to one file: a newly chosen zip (or a pick that is no
  // longer offered) starts again from the first, safest option.
  const [pick, setPick] = useState<{ file: File | null; mode: ImportBackupMode } | null>(null);
  const mode =
    pick && pick.file === file && modes.some((m) => m.mode === pick.mode) ? pick.mode : modes[0].mode;
  const [iamPick, setIamPick] = useState<{ file: File | null; iam: ImportIamMode } | null>(null);
  const iam: ImportIamMode = iamPick && iamPick.file === file ? iamPick.iam : 'replace';
  const [nodePick, setNodePick] = useState<{ file: File | null; node: ImportNodeSettings } | null>(null);
  const node: ImportNodeSettings = nodePick && nodePick.file === file ? nodePick.node : 'keep';
  const writesIam = RESTORE_MODES.find((m) => m.mode === mode)?.iam ?? false;

  return (
    <GuardedModal
      title="Restore backup"
      open={file !== null}
      onCancel={onCancel}
      footer={[
        <GuardedCancel key="cancel" />,
        <Button
          key="restore"
          type="primary"
          danger={mode === 'full' || (writesIam && iam === 'replace')}
          onClick={() => file && onRestore(file, mode, iam, node)}
        >
          Restore
        </Button>,
      ]}
    >
      <Space orientation="vertical" size={12} style={{ width: '100%' }}>
        <Text>
          Choose what to restore from <CodeChip>{file?.name}</CodeChip>.
        </Text>
        {iamDeclarative && (
          <Alert
            type="warning"
            showIcon
            title="IAM is managed by YAML (declarative mode), so only Config only is available. Restore users, groups and OIDC providers by editing access.iam_* in your YAML config and applying it."
          />
        )}
        {iamLoadError && (
          <Alert
            type="warning"
            showIcon
            title={`Could not load the IAM mode, so only Config only is offered. Reload the page to see every restore option. ${iamLoadError}`}
          />
        )}
        <Radio.Group
          aria-label="What to restore"
          value={mode}
          onChange={(e) => setPick({ file, mode: e.target.value })}
          style={{ width: '100%' }}
        >
          <Space orientation="vertical" size={10} style={{ width: '100%' }}>
            {modes.map((m) => (
              <Radio key={m.mode} value={m.mode}>
                <Text strong>{m.label}</Text>
                <br />
                <Text type="secondary" style={{ fontSize: 12 }}>
                  {m.help}
                </Text>
              </Radio>
            ))}
          </Space>
        </Radio.Group>
        {mode !== 'iam-only' && (
          <>
            <Text strong>Settings of this node</Text>
            <Radio.Group
              value={node}
              onChange={(e) => setNodePick({ file, node: e.target.value })}
              style={{ width: '100%' }}
              aria-label="Settings of this node"
            >
              <Space orientation="vertical" size={10} style={{ width: '100%' }}>
                {RESTORE_NODE_SETTINGS.map((m) => (
                  <Radio key={m.node} value={m.node}>
                    <Text strong>{m.label}</Text>
                    <br />
                    <Text type="secondary" style={{ fontSize: 12 }}>
                      {m.help}
                    </Text>
                  </Radio>
                ))}
              </Space>
            </Radio.Group>
          </>
        )}
        {writesIam && (
          <>
            <Text strong>Users, groups and OIDC providers that exist now</Text>
            <Radio.Group
              value={iam}
              onChange={(e) => setIamPick({ file, iam: e.target.value })}
              style={{ width: '100%' }}
              aria-label="Users, groups and OIDC providers that exist now"
            >
              <Space orientation="vertical" size={10} style={{ width: '100%' }}>
                {RESTORE_IAM_MODES.map((m) => (
                  <Radio key={m.iam} value={m.iam}>
                    <Text strong>{m.label}</Text>
                    <br />
                    <Text type="secondary" style={{ fontSize: 12 }}>
                      {m.help}
                    </Text>
                  </Radio>
                ))}
              </Space>
            </Radio.Group>
          </>
        )}
      </Space>
    </GuardedModal>
  );
}
