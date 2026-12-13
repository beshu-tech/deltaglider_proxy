import type { ComponentProps } from 'react';
import { useColors } from '../ThemeContext';
import { AdminGateScreen } from '../components/admin/AdminGateScreen';
import { useAdminGate } from '../components/admin/useAdminGate';
import SettingsPage from '../next/SettingsPage';

type Props = ComponentProps<typeof SettingsPage> & { onBack: () => void };

/** The new Settings screen behind the classic admin sign-in. */
export default function GatedSettingsScreen({ onBack, ...props }: Props) {
  const gate = useAdminGate('next');
  const colors = useColors();
  if (!gate.authed || gate.checkingSession) {
    return (
      <div style={{ display: 'flex', minHeight: '100vh', background: colors.BG_BASE }}>
        <AdminGateScreen gate={gate} onBack={onBack} />
      </div>
    );
  }
  return <SettingsPage {...props} />;
}
