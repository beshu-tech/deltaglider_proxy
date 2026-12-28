import { useId, useState } from 'react';
import { useQuery, useQueryClient } from '@tanstack/react-query';
import { getSection, removeBootstrapCredentials } from '../adminApi';
import { envOverrideHelp, findEnvOverride } from '../envOverrides';
import { ApiError, isSessionExpired } from '../errorHandling';
import { StorageAskCancelled, withStorageConfirm } from '../confirmBroker';
import { useSessionExpiredOn } from '../hooks/useSessionExpiredOn';
import { useAdminConfig } from '../queries/config';
import { useUsers } from '../queries/users';
import { qk } from '../queries/keys';
import { ActionRow, BoxedGroup, PropertyRow } from '../kit/BoxedList';
import { Button } from '../kit/Button';
import { Dialog } from '../kit/Dialog';
import { NO_VALUE } from '../kit/logic';
import { LoadingState, Placeholder } from '../kit/StatePage';
import { StatusText } from '../kit/Status';
import { useToast } from '../kit/toastContext';
import { AdminPasswordDialog, AuthModeDialog, BootstrapCredentialsDialog, IamModeDialog } from './CredentialsDialogs';
import { accessFacts, AUTH_MODE_LABEL, authModeDoneTitle, IAM_MODE_LABEL, removeBootstrapText, signingState, type AccessBody, type S3Facts } from './credentialsView';
import { failureSentence } from './errorText';
import { leafCaption } from './settingsNav';
import { usePageWrites } from './useSettingWrite';
import { WriteBanner } from './WriteBanner';

type Open = 'iam' | 'auth' | 'keys' | 'remove' | 'password' | null;

/** Settings › Credentials & Mode: IAM mode, S3 authentication, the bootstrap pair and the admin password; every change is a dialog. */
export function CredentialsView({ onSessionExpired }: { onSessionExpired: () => void }) {
  const toast = useToast();
  const qc = useQueryClient();
  const page = usePageWrites(onSessionExpired);
  const config = useAdminConfig({ onSessionExpired });
  // Only the facts are kept: the section body (redacted, but with the declared users) leaves no cache entry.
  const facts = useQuery({ queryKey: [...qk.config(), 'access-facts'], queryFn: async () => accessFacts(await getSection<AccessBody>('access')) });
  useSessionExpiredOn(facts.error, onSessionExpired);
  // IAM users decide signing on the server: the pair and open access apply only while there are none.
  const users = useUsers();
  useSessionExpiredOn(users.error, onSessionExpired);
  const [open, setOpen] = useState<Open>(null);
  const authNote = useId();
  const keyNote = useId();
  const close = () => setOpen(null);

  const heading = (
    <header className="next-pagehead">
      <div className="next-viewhead">
        <h1 className="next-title" tabIndex={-1}>Credentials &amp; Mode</h1>
      </div>
      <p className="next-caption">{leafCaption('access/credentials')}</p>
    </header>
  );
  if (facts.isLoading || config.isLoading || users.isLoading) return <LoadingState label="Loading the access settings" heading="Credentials & Mode" />;
  if (!facts.data || !config.data || !users.data) {
    return (
      <Placeholder
        level={1}
        icon="warning"
        title="Access Settings Cannot Be Loaded"
        description={failureSentence(facts.error ?? config.error ?? users.error, 'The access settings did not load')}
        action={<Button variant="pill" onPress={() => void Promise.all([facts.refetch(), config.refetch(), users.refetch()])}>Retry</Button>}
      />
    );
  }
  const f = facts.data;
  const cfg = config.data;
  const authEnv = findEnvOverride(cfg.env_overrides, 'access.authentication');
  const keyEnv = findEnvOverride(cfg.env_overrides, 'access.access_key_id');
  const running = cfg.access_key_id ?? null;
  const authMode = authEnv ? accessFacts({ authentication: authEnv.value }).authMode : f.authMode;
  const s3: S3Facts = { pair: running, authMode, iamUsers: users.data };
  const signing = signingState(s3);
  const multiInstance = Boolean(cfg.config_sync_bucket);

  const removeWork = async (): Promise<string | null> => {
    try {
      const { warnings } = await withStorageConfirm((c) => removeBootstrapCredentials(c));
      close();
      page.report({ warnings });
      toast({ title: 'Bootstrap credentials removed' });
      await qc.invalidateQueries({ queryKey: qk.config() });
      return null;
    } catch (e) {
      if (isSessionExpired(e)) {
        onSessionExpired();
        return null;
      }
      // A closed tick dialog is the user's choice: the dialog stays, with no error.
      if (e instanceof StorageAskCancelled) return null;
      if (e instanceof ApiError && (e.status === 404 || e.status === 405)) {
        return 'This proxy cannot remove the bootstrap credentials here. Remove access.access_key_id and access.secret_access_key from the YAML configuration instead';
      }
      return failureSentence(e, 'The proxy did not remove the bootstrap credentials');
    }
  };
  const applied = (title: string) => (answer: Parameters<typeof page.report>[0]) => {
    close();
    page.report(answer);
    toast({ title });
    void qc.invalidateQueries({ queryKey: qk.config() });
  };

  return (
    <>
      <WriteBanner page={page} />
      {heading}

      <BoxedGroup level={2} title="IAM Mode" caption="Where users, groups, providers and mapping rules are managed">
        <PropertyRow label="Mode" value={IAM_MODE_LABEL[f.iamMode]} />
        <ActionRow label="Change IAM Mode…" onPress={() => setOpen('iam')} />
      </BoxedGroup>

      <BoxedGroup level={2} title="S3 Authentication" captionId={authNote} caption={authEnv ? envOverrideHelp(authEnv) : 'Whether S3 clients must sign their requests'}>
        <PropertyRow label="Signing" value={<StatusText tone={signing.tone}>{signing.value}</StatusText>} below={signing.below} />
        <PropertyRow label="Mode" value={AUTH_MODE_LABEL[authMode]} />
        <ActionRow label="Change Authentication Mode…" onPress={() => setOpen('auth')} isDisabled={authEnv !== null} describedBy={authEnv ? authNote : undefined} />
      </BoxedGroup>

      <BoxedGroup
        level={2}
        title="Bootstrap Credentials"
        captionId={keyNote}
        caption={keyEnv ? envOverrideHelp(keyEnv) : 'One S3 key pair that works before IAM users exist. It is not the admin password'}
      >
        <PropertyRow label="Access Key ID" mono value={running ?? NO_VALUE} />
        <PropertyRow label="Secret Access Key" value={running ? 'Stored, never shown' : NO_VALUE} />
        <ActionRow label={running ? 'Change Credentials…' : 'Set Credentials…'} onPress={() => setOpen('keys')} isDisabled={keyEnv !== null} describedBy={keyEnv ? keyNote : undefined} />
        {running && !keyEnv && <ActionRow label="Remove Credentials…" destructive onPress={() => setOpen('remove')} />}
      </BoxedGroup>

      <BoxedGroup
        level={2}
        title="Admin Password"
        caption={
          <>
            It opens the admin settings and signs their sessions. It is not the S3 secret, and it does not encrypt the IAM database. Reset a lost password with the CLI flag{' '}
            <code className="kit-mono">--set-bootstrap-password</code>; the IAM database stays readable
          </>
        }
      >
        <ActionRow label="Change Admin Password…" onPress={() => setOpen('password')} />
      </BoxedGroup>

      {open === 'iam' && (
        <IamModeDialog
          facts={f}
          onClose={close}
          onSessionExpired={onSessionExpired}
          onDone={(answer, mode) => applied(mode === 'declarative' ? 'Declarative IAM mode on' : 'GUI-managed IAM mode on')(answer)}
        />
      )}
      {open === 'auth' && (
        <AuthModeDialog
          current={authMode}
          s3={s3}
          onClose={close}
          onSessionExpired={onSessionExpired}
          onDone={(answer, mode) => applied(authModeDoneTitle(mode, s3))(answer)}
        />
      )}
      {open === 'keys' && <BootstrapCredentialsDialog s3={s3} onClose={close} onSessionExpired={onSessionExpired} onDone={applied('Bootstrap credentials saved')} />}
      {open === 'password' && (
        <AdminPasswordDialog
          multiInstance={multiInstance}
          onClose={close}
          onSessionExpired={onSessionExpired}
          onDone={() => {
            close();
            toast({ title: 'Admin password changed' });
          }}
        />
      )}
      <Dialog
        isOpen={open === 'remove'}
        title="Remove Bootstrap Credentials?"
        actionLabel="Remove Credentials"
        busyLabel="Removing…"
        destructive
        target={{ kind: 'Access Key ID', name: running ?? '' }}
        onCancel={close}
        onAction={removeWork}
      >
        <p>{running ? removeBootstrapText(s3) : ''}</p>
      </Dialog>
    </>
  );
}
