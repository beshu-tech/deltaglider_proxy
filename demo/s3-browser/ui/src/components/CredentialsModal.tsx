import type { ReactNode } from 'react';
import { Button, Space, Typography } from 'antd';
import { Modal } from './Modal';
import { Alert } from './Alert';
import { CopyOutlined } from '@ant-design/icons';
import { useCopyToClipboard } from '../useCopyToClipboard';
import IconButton from './IconButton';

const { Text } = Typography;

interface CredentialsModalProps {
  accessKey: string;
  secretKey: string;
  /** Dialog title, e.g. "User created: save these credentials". */
  title: string;
  /** What else changed with this create, e.g. the first user's switch of sign-in to IAM mode. */
  note?: ReactNode;
  onClose: () => void;
}

/**
 * Newly created or rotated IAM credentials. The server returns the secret
 * exactly once, so only the explicit "I copied it" button closes this:
 * no Escape, no mask click, no close icon, and no parent re-render (a URL
 * change, a list refetch) can take it away.
 */
export default function CredentialsModal({ accessKey, secretKey, title, note, onClose }: CredentialsModalProps) {
  const { copy } = useCopyToClipboard();
  return (
    <Modal
      open
      title={title}
      closable={false}
      mask={{ closable: false }}
      keyboard={false}
      footer={<Button type="primary" onClick={onClose}>I copied it</Button>}
    >
      {note && <Alert type="info" showIcon title={note} style={{ marginBottom: 16 }} />}
      <Text type="secondary" style={{ fontSize: 13, fontWeight: 600, display: 'block', marginBottom: 4 }}>Access key</Text>
      <Space.Compact block style={{ marginBottom: 12, alignItems: 'center' }}>
        <Text code data-raw="" style={{ fontFamily: 'var(--font-mono)', flex: 1, wordBreak: 'break-all' }}>{accessKey}</Text>
        <IconButton
          icon={<CopyOutlined />}
          label="Copy access key"
          onClick={() => void copy(accessKey, { successMessage: 'Access key copied' })}
        />
      </Space.Compact>
      <Text type="secondary" style={{ fontSize: 13, fontWeight: 600, display: 'block', marginBottom: 4 }}>Secret key</Text>
      <Space.Compact block style={{ alignItems: 'center' }}>
        <Text code data-raw="" style={{ fontFamily: 'var(--font-mono)', flex: 1, wordBreak: 'break-all' }}>{secretKey}</Text>
        <IconButton
          icon={<CopyOutlined />}
          label="Copy secret key"
          onClick={() => void copy(secretKey, { successMessage: 'Secret key copied' })}
        />
      </Space.Compact>
      <Text type="warning" style={{ fontSize: 12, marginTop: 12, display: 'block' }}>
        This is the only time the secret is shown. Store it now.
      </Text>
    </Modal>
  );
}
