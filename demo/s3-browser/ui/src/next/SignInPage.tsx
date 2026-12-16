import { type FormEvent } from 'react';
import '../kit/kit.css';
import './next.css';
import { CodeTokenText } from '../components/CodeTokenText';
import { useConnect, type ConnectError, type ConnectOutcome } from '../hooks/useConnect';
import { BoxedGroup, EntryRow, ExpanderRow, LinkRow, PropertyRow, TextAreaRow } from '../kit/BoxedList';
import { Button } from '../kit/Button';
import { Banner } from '../kit/Shell';
import { LoadingState } from '../kit/StatePage';
import type { PlainError } from '../plainError';
import { SIGN_IN_TEXT } from '../signInView';
import { useTheme } from '../ThemeContext';
import { settingsHref } from './settingsNav';

const USERS = settingsHref({ page: 'users' });
const PASSWORD = { showLabel: 'Show the password', hideLabel: 'Hide the password' };
const SECRET = { showLabel: 'Show the secret access key', hideLabel: 'Hide the secret access key', current: true };

/** The way an SSO button returns: the page that asked, with its interface flag. */
const here = () => window.location.pathname + window.location.search;

/** The error of a failed sign-in: one sentence, the raw text behind Details; the request id is the hover text. */
function Failure({ error }: { error: ConnectError | PlainError }) {
  const requestId = 'requestId' in error ? error.requestId : undefined;
  return (
    <>
      <Banner urgent>
        <span title={requestId ? `Request ID: ${requestId}` : undefined}>{error.text}</span>
      </Banner>
      {error.details && (
        <BoxedGroup>
          <ExpanderRow title="Details">
            <PropertyRow label="Server Answer" below={error.details} mono />
          </ExpanderRow>
        </BoxedGroup>
      )}
    </>
  );
}

/** The sign-in screen of the new interface: the admin password or the access keys, SSO, and the database key recovery. */
export default function SignInPage({ onConnect, showError, notice }: {
  onConnect: (outcome: ConnectOutcome) => void;
  showError?: boolean;
  /** Why the screen is back (the session ended). */
  notice?: string;
}) {
  const { isDark, toggleTheme } = useTheme();
  const c = useConnect({ onConnect, usersUrl: USERS });
  const { form, error, recovery } = c;
  const themeButton = (
    <Button variant="flat" onPress={toggleTheme}>
      {isDark ? 'Use Light Theme' : 'Use Dark Theme'}
    </Button>
  );

  if (c.detecting) {
    return (
      <main className="next-gate">
        <LoadingState label="Checking how to sign in" heading="Sign In" />
      </main>
    );
  }

  if (recovery.show) {
    return (
      <main className="next-gate">
        <div className="next-gate__card">
          {recovery.keyFound ? (
            <>
              <h1 className="next-title" tabIndex={-1}>{SIGN_IN_TEXT.recoveryFoundTitle}</h1>
              <p className="next-caption"><CodeTokenText text={SIGN_IN_TEXT.recoveryFoundText} /></p>
            </>
          ) : (
            <form
              className="next-gate__card"
              onSubmit={(e: FormEvent) => {
                e.preventDefault();
                void recovery.submit();
              }}
            >
              <h1 className="next-title" tabIndex={-1}>{SIGN_IN_TEXT.recoveryTitle}</h1>
              <p className="next-caption"><CodeTokenText text={SIGN_IN_TEXT.recoveryText} /></p>
              <p className="next-caption"><CodeTokenText text={SIGN_IN_TEXT.recoveryAsk} /></p>
              {recovery.error && <Failure error={recovery.error} />}
              <BoxedGroup caption={SIGN_IN_TEXT.recoveryLost}>
                <TextAreaRow label="Config DB Key" value={recovery.key} onChange={recovery.setKey} mono rows={2} />
              </BoxedGroup>
              <Button variant="suggested" type="submit" isPending={recovery.loading} isDisabled={!recovery.key.trim()}>Try Key</Button>
            </form>
          )}
        </div>
      </main>
    );
  }

  if (c.openSignedOutReconnect) {
    return (
      <main className="next-gate">
        <div className="next-gate__card">
          <h1 className="next-title" tabIndex={-1}>{SIGN_IN_TEXT.signedOutTitle}</h1>
          {error && <Failure error={error} />}
          <p className="next-caption">{SIGN_IN_TEXT.signedOutText}</p>
          <Button variant="suggested" isPending={c.loading} onPress={() => void c.reconnectOpen()}>Connect Again</Button>
          {themeButton}
        </div>
      </main>
    );
  }

  const credentials = c.externalProviders.length === 0 || c.showAdvanced;
  return (
    <main className="next-gate">
      <form
        className="next-gate__card"
        onSubmit={(e: FormEvent) => {
          e.preventDefault();
          void c.connect();
        }}
      >
        <h1 className="next-title" tabIndex={-1}>Sign In to DeltaGlider Proxy</h1>
        {notice && !error && <Banner>{notice}</Banner>}
        {showError && !error && !notice && <Banner>{SIGN_IN_TEXT.storedInvalid}</Banner>}
        {error && <Failure error={error} />}
        {c.externalProviders.length > 0 && (
          <BoxedGroup>
            {c.externalProviders.map((p) => (
              <LinkRow key={p.name} href={`/_/api/admin/oauth/authorize/${encodeURIComponent(p.name)}?next=${encodeURIComponent(here())}`} title={`Sign in with ${p.display_name || p.name}`} />
            ))}
          </BoxedGroup>
        )}
        {!credentials && <Button variant="flat" onPress={() => c.setShowAdvanced(true)}>{SIGN_IN_TEXT.withCredentials}</Button>}
        {credentials && (
          <>
            {c.choices.noCredentialNotice && <Banner>{SIGN_IN_TEXT.noCredential}</Banner>}
            {c.isBootstrap ? (
              <BoxedGroup caption={SIGN_IN_TEXT.passwordHint}>
                <EntryRow label="Admin Password" value={form.adminPassword} onChange={form.setAdminPassword} password={{ ...PASSWORD, current: true }} autoFocus={c.externalProviders.length === 0} />
              </BoxedGroup>
            ) : (
              <BoxedGroup>
                <EntryRow label="Access Key ID" value={form.accessKey} onChange={form.setAccessKey} mono autoFocus={c.externalProviders.length === 0} />
                <EntryRow label="Secret Access Key" value={form.secretKey} onChange={form.setSecretKey} mono password={SECRET} />
              </BoxedGroup>
            )}
            <Button variant="suggested" type="submit" isPending={c.loading}>Sign In</Button>
          </>
        )}
        {themeButton}
      </form>
    </main>
  );
}
