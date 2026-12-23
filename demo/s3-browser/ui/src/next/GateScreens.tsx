import type { ReactNode } from 'react';
import '../kit/kit.css';
import './next.css';
import type { ExternalProviderInfo } from '../adminApi';
import type { DeniedReason } from '../adminDenial';
import { ADMIN_GATE_TEXT, useAdminLogin } from '../hooks/useAdminLogin';
import { BoxedGroup, EntryRow, LinkRow } from '../kit/BoxedList';
import { Button } from '../kit/Button';
import { Banner } from '../kit/Shell';
import { LoadingState, Placeholder } from '../kit/StatePage';
import { settingsHref } from './settingsNav';

/** The page of a gate screen: one centred column with the page's h1. */
function Gate({ children }: { children: ReactNode }) {
  return (
    <main className="next-gate">
      <div className="next-gate__card">{children}</div>
    </main>
  );
}

/** The session is being restored: nothing for about 3 s, then a spinner. */
export function GateLoading({ label }: { label: string }) {
  return (
    <main className="next-gate">
      <LoadingState label={label} heading="DeltaGlider Proxy" />
    </main>
  );
}

/** A user without the admin action: nothing to sign in to. */
export function AdminAccessDenied({ onBack, reason = 'no-admin' }: { onBack: () => void; reason?: DeniedReason }) {
  return (
    <main className="next-gate">
      <Placeholder
        level={1}
        icon="lock"
        title="Access Denied"
        description={ADMIN_GATE_TEXT.denied(reason)}
        action={<Button variant="pill" onPress={onBack}>Back to Objects</Button>}
      />
    </main>
  );
}

/** The admin password sign-in of Settings, and the SSO links of the providers. */
export function AdminLogin({ externalProviders, s3BrowserSessionOnly, openAccess, initialError = '', onAuthed, onBack }: {
  externalProviders: ExternalProviderInfo[];
  /** A file-browser-only session is active (explains why Settings still asks). */
  s3BrowserSessionOnly: boolean;
  openAccess: boolean;
  initialError?: string;
  onAuthed: () => void;
  onBack: () => void;
}) {
  const login = useAdminLogin({ initialError, onAuthed });
  const next = window.location.pathname + window.location.search;
  return (
    <main className="next-gate">
      <form
        className="next-gate__card"
        onSubmit={(e) => {
          e.preventDefault();
          void login.submit();
        }}
      >
        <h1 className="next-title" tabIndex={-1}>Admin Login</h1>
        <p className="next-caption">{ADMIN_GATE_TEXT.signInCaption(externalProviders.length > 0)}</p>
        {s3BrowserSessionOnly && <Banner>{`${openAccess ? 'Open access.' : 'File browser session active.'} ${ADMIN_GATE_TEXT.browserSession(openAccess)}`}</Banner>}
        {login.error && <Banner urgent>{login.error}</Banner>}
        {externalProviders.length > 0 && (
          <BoxedGroup>
            {externalProviders.map((p) => (
              <LinkRow key={p.name} href={`/_/api/admin/oauth/authorize/${encodeURIComponent(p.name)}?next=${encodeURIComponent(next)}`} title={`Sign in with ${p.display_name || p.name}`} />
            ))}
          </BoxedGroup>
        )}
        <BoxedGroup>
          <EntryRow
            label="Admin Password"
            value={login.password}
            onChange={login.setPassword}
            password={{ showLabel: 'Show the password', hideLabel: 'Hide the password', current: true }}
            autoFocus={externalProviders.length === 0}
          />
        </BoxedGroup>
        <Button variant="suggested" type="submit" isPending={login.loading} isDisabled={!login.password}>Sign In</Button>
        <Button variant="flat" onPress={onBack}>Cancel</Button>
      </form>
    </main>
  );
}

/** An admin URL that names no page: say so, and offer the nearest real one. */
export function AdminMissing({ path, nearest }: { path: string; nearest: { label: string; href: string } | null }) {
  const dashboard = settingsHref({ page: 'dashboard' });
  // The nearest page can be the dashboard itself: one link then, not two with the same target.
  const near = nearest && nearest.href !== dashboard ? nearest : null;
  return (
    <Gate>
      <Placeholder
        level={1}
        icon="warning"
        title="This Settings Page Does Not Exist"
        description={`There is no page at /_/admin/${path}. The link may be old or mistyped.`}
        action={
          <>
            {near && <a className="kit-btn kit-btn--pill" href={near.href}>{`Go to ${near.label}`}</a>}
            <a className={near ? 'kit-btn kit-btn--normal' : 'kit-btn kit-btn--pill'} href={dashboard}>Back to the Dashboard</a>
          </>
        }
      />
    </Gate>
  );
}
