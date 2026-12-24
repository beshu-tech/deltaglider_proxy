import { Button, Input, Space, Typography } from 'antd';
import { Alert } from '../Alert';
import { LockOutlined } from '@ant-design/icons';
import type { ExternalProviderInfo } from '../../adminApi';
import type { DeniedReason } from '../../adminDenial';
import { ADMIN_GATE_TEXT, useAdminLogin } from '../../hooks/useAdminLogin';
import { useColors } from '../../ThemeContext';
import OAuthProviderList from '../OAuthProviderList';

const { Text } = Typography;

/** IAM user without the admin action: nothing to sign in to. */
export function AdminAccessDenied({ onBack, reason = 'no-admin' }: { onBack: () => void; reason?: DeniedReason }) {
  const colors = useColors();
  return (
    <div style={{ display: 'flex', alignItems: 'center', justifyContent: 'center', flex: 1, background: colors.BG_BASE }}>
      <div style={{ width: 380, padding: 32, textAlign: 'center' }}>
        <LockOutlined style={{ fontSize: 32, color: colors.ACCENT_RED, marginBottom: 12 }} />
        <div><Text className="dg-display" style={{ fontSize: 20 }}>Access Denied</Text></div>
        <Text type="secondary" style={{ fontSize: 13, display: 'block', marginTop: 8, marginBottom: 24 }}>
          {ADMIN_GATE_TEXT.denied(reason)}
        </Text>
        <Button type="primary" onClick={onBack}>Back to Browser</Button>
      </div>
    </div>
  );
}

interface LoginGateProps {
  externalProviders: ExternalProviderInfo[];
  /** A file-browser-only session is active (explains why Settings still asks). */
  s3BrowserSessionOnly: boolean;
  openAccess: boolean;
  /** An error from the automatic sign-in attempt, shown until the next try. */
  initialError?: string;
  onAuthed: () => void;
  onBack: () => void;
}

/** Admin password sign-in, plus OAuth buttons when providers exist. */
export function AdminLoginGate({ externalProviders, s3BrowserSessionOnly, openAccess, initialError = '', onAuthed, onBack }: LoginGateProps) {
  const colors = useColors();
  const { password, setPassword, loading: loginLoading, error: loginError, submit: handleLogin } = useAdminLogin({ initialError, onAuthed });

  return (
    <div style={{ display: 'flex', alignItems: 'center', justifyContent: 'center', flex: 1, background: colors.BG_BASE }}>
      <form onSubmit={e => { e.preventDefault(); void handleLogin(); }} style={{ width: 380, padding: 32 }}>
        <div style={{ textAlign: 'center', marginBottom: 24 }}>
          <LockOutlined style={{ fontSize: 32, color: colors.ACCENT_BLUE, marginBottom: 12 }} />
          <div><Text className="dg-display" style={{ fontSize: 20 }}>Admin Login</Text></div>
          <Text type="secondary" style={{ fontSize: 13 }}>
            {ADMIN_GATE_TEXT.signInCaption(externalProviders.length > 0)}
          </Text>
        </div>
        {s3BrowserSessionOnly && (
          <Alert
            type="info"
            showIcon
            title={openAccess ? 'Open access' : 'File browser session active'}
            description={ADMIN_GATE_TEXT.browserSession(openAccess)}
            style={{ marginBottom: 16 }}
          />
        )}
        {/* OAuth provider buttons */}
        {externalProviders.length > 0 && (
          <div style={{ marginBottom: 16 }}>
            <OAuthProviderList providers={externalProviders} nextUrl="/_/admin" />
            <div style={{ display: 'flex', alignItems: 'center', gap: 12, margin: '16px 0' }}>
              <div style={{ flex: 1, height: 1, background: colors.BORDER }} />
              <Text type="secondary" style={{ fontSize: 12 }}>or</Text>
              <div style={{ flex: 1, height: 1, background: colors.BORDER }} />
            </div>
          </div>
        )}
        {loginError && <Alert type="error" title={loginError} showIcon style={{ marginBottom: 16 }} />}
        <Input.Password
          aria-label="Admin password"
          placeholder="Admin password"
          value={password}
          onChange={e => setPassword(e.target.value)}
          onPressEnter={() => void handleLogin()}
          size="large"
          autoFocus={externalProviders.length === 0}
          style={{ marginBottom: 16 }}
        />
        <Space style={{ width: '100%' }} orientation="vertical">
          <Button type="primary" htmlType="submit" block size="large" loading={loginLoading} disabled={!password}
            style={{ height: 44, fontWeight: 600 }}>
            Sign In
          </Button>
          <Button type="text" block onClick={onBack} style={{ color: colors.TEXT_MUTED }}>Cancel</Button>
        </Space>
      </form>
    </div>
  );
}
