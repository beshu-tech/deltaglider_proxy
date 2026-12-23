import type { ComponentProps } from 'react';
import { useAdminGate } from '../components/admin/useAdminGate';
import { AdminAccessDenied, AdminLogin, AdminMissing, GateLoading } from '../next/GateScreens';
import type { AdminTarget } from '../next/settingsNav';
import SettingsPage from '../next/SettingsPage';

type Props = Omit<ComponentProps<typeof SettingsPage>, 'route'> & { target: AdminTarget; onBack: () => void };

/** The Settings screen behind the admin sign-in, all in the new interface's kit. */
export default function GatedSettingsScreen({ target, onBack, ...props }: Props) {
  const gate = useAdminGate('next');
  if (gate.checkingSession) return <GateLoading label="Checking your session" />;
  if (gate.accessDenied) return <AdminAccessDenied onBack={onBack} reason={gate.deniedReason} />;
  if (!gate.authed) {
    return (
      <AdminLogin
        externalProviders={gate.externalProviders}
        s3BrowserSessionOnly={gate.s3BrowserSessionOnly}
        openAccess={gate.openAccess}
        initialError={gate.loginError}
        onAuthed={() => gate.setAuthed(true)}
        onBack={onBack}
      />
    );
  }
  if (target.kind === 'missing') return <AdminMissing path={target.path} nearest={target.nearest} />;
  return <SettingsPage {...props} route={target.route} />;
}
