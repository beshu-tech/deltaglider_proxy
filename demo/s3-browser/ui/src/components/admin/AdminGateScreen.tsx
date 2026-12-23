import type { ReactNode } from 'react';
import { Spin } from 'antd';
import { useColors } from '../../ThemeContext';
import { AdminAccessDenied, AdminLoginGate } from './AdminLoginGate';
import type { AdminGate } from './useAdminGate';

/** What stands in for a Settings screen until the session is an admin one; null once it is. */
export function AdminGateScreen({ gate, onBack }: { gate: AdminGate; onBack: () => void }): ReactNode {
  const colors = useColors();
  if (gate.checkingSession) {
    return (
      <div style={{ display: 'flex', alignItems: 'center', justifyContent: 'center', flex: 1, background: colors.BG_BASE }}>
        <Spin size="large" />
      </div>
    );
  }
  if (gate.authed) return null;
  if (gate.accessDenied) return <AdminAccessDenied onBack={onBack} reason={gate.deniedReason} />;
  return (
    <AdminLoginGate
      externalProviders={gate.externalProviders}
      s3BrowserSessionOnly={gate.s3BrowserSessionOnly}
      openAccess={gate.openAccess}
      initialError={gate.loginError}
      onAuthed={() => gate.setAuthed(true)}
      onBack={onBack}
    />
  );
}
