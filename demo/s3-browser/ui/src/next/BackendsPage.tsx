import { useId, useRef, useState } from 'react';
import { Link } from 'react-aria-components';
import { useQueryClient } from '@tanstack/react-query';
import {
  backendHealthSentence,
  deleteBackend,
  probeBackend,
  validateSection,
  type BackendInfo,
  type ConfirmHeaders,
} from '../adminApi';
import { applySection } from '../applySection';
import { backendKind } from '../backendSummary';
import { backendBucketCountText, backendBucketCounts } from '../bucketEncryption';
import { envOverrideHelp, findEnvOverride } from '../envOverrides';
import { isSessionExpired } from '../errorHandling';
import { useSessionExpiredOn } from '../hooks/useSessionExpiredOn';
import { failureText } from './errorText';
import { useAdminConfig } from '../queries/config';
import { useBackends, useBucketOrigins } from '../queries/backends';
import { qk } from '../queries/keys';
import { relativeTime } from '../utils';
import { ActionRow, BoxedGroup, LinkRow, PropertyRow, SwitchRow } from '../kit/BoxedList';
import { Button, IconButton } from '../kit/Button';
import { Dialog } from '../kit/Dialog';
import { PathBar } from '../kit/PathBar';
import { LoadingState, Placeholder } from '../kit/StatePage';
import { StatusText } from '../kit/Status';
import { useToast } from '../kit/toastContext';
import { AddBackendDialog, EditConnectionDialog } from './BackendDialogs';
import {
  atomicWritesWords,
  backendSubtitle,
  bucketsByBackend,
  encryptionWords,
  nameList,
  reachability,
  removeBlockedReason,
} from './backendsView';
import { withParams } from '../nextUi';
import { classicPage, leafCaption, settingsHref } from './settingsNav';
import { useInstantSetting, usePageWrites } from './useSettingWrite';
import { WriteBanner } from './WriteBanner';
import { useCopy } from './useObjectActions';

interface PageProps {
  navigate: (url: string, opts?: { replace?: boolean }) => void;
  onSessionExpired: () => void;
}

const LIST_HREF = settingsHref({ page: 'backends' });
const CLASSIC_BACKENDS = classicPage('storage/backends');

/** The backend list and the shared reads; a failed first load is the page's one state. */
function useBackendData(onSessionExpired: () => void) {
  const backends = useBackends();
  const origins = useBucketOrigins();
  useSessionExpiredOn(backends.error, onSessionExpired);
  useSessionExpiredOn(origins.error, onSessionExpired);
  const buckets = origins.data ? bucketsByBackend(origins.data.buckets) : null;
  return { backends, origins, buckets };
}

function LoadFailed({ error, onRetry, level }: { error: unknown; onRetry: () => void; level?: 1 | 2 }) {
  return (
    <Placeholder
      level={level}
      icon="warning"
      title="Backends Cannot Be Loaded"
      description={failureText(error, 'The proxy did not answer')}
      action={<Button variant="pill" onPress={onRetry}>Retry</Button>}
    />
  );
}

/** Settings › Backends: one row for each backend, and Add Backend…. */
export function BackendsList({ navigate, onSessionExpired }: PageProps) {
  const toast = useToast();
  const { backends, buckets } = useBackendData(onSessionExpired);
  const [adding, setAdding] = useState(false);
  const list = backends.data?.backends ?? [];
  const defaultName = backends.data?.default_backend ?? null;

  let content;
  if (backends.isLoading) content = <LoadingState label="Loading the backends" />;
  else if (!backends.data) content = <LoadFailed error={backends.error} onRetry={() => void backends.refetch()} />;
  else
    content = (
      <BoxedGroup level={2}>
        {list.map((b) => {
          const state = reachability(b.health);
          return (
            <LinkRow
              key={b.name}
              href={settingsHref({ page: 'backend', name: b.name })}
              title={<span className="kit-mono">{b.name}</span>}
              subtitle={backendSubtitle(b, buckets ? (buckets[b.name]?.length ?? 0) : null, b.name === defaultName)}
              value={<StatusText tone={state.tone}>{state.label}</StatusText>}
            />
          );
        })}
        <ActionRow icon="add" label="Add Backend…" onPress={() => setAdding(true)} />
      </BoxedGroup>
    );

  return (
    <>
      <header className="next-pagehead">
        <div className="next-viewhead">
          <h1 className="next-title" tabIndex={-1}>Backends</h1>
        </div>
        <p className="next-caption">{leafCaption('storage/backends')}</p>
      </header>
      {content}
      {adding && (
        <AddBackendDialog
          existing={list.map((b) => b.name)}
          currentDefault={list.find((b) => b.name === defaultName)}
          onCancel={() => setAdding(false)}
          onSessionExpired={onSessionExpired}
          onAdded={(name) => {
            setAdding(false);
            toast({ title: `Backend ${name} added` });
            navigate(settingsHref({ page: 'backend', name }));
          }}
        />
      )}
    </>
  );
}

/** Settings › Backends › one backend: Health, Connection, Routing, Encryption, Remove. */
export function BackendDetail({ name, navigate, onSessionExpired }: PageProps & { name: string }) {
  const toast = useToast();
  const copy = useCopy();
  const qc = useQueryClient();
  const { backends, origins, buckets } = useBackendData(onSessionExpired);
  const config = useAdminConfig({ onSessionExpired });
  const [testing, setTesting] = useState(false);
  const [editing, setEditing] = useState(false);
  const [removing, setRemoving] = useState(false);
  const [askDefault, setAskDefault] = useState<{ from: string } | null>(null);
  const editReasonId = useId();
  const removeReasonId = useId();
  const page = usePageWrites(onSessionExpired);
  // The confirmation the next default write carries (set by the dialog that asked for it).
  const confirmNext = useRef<ConfirmHeaders | undefined>(undefined);

  const refresh = () =>
    Promise.all([
      qc.invalidateQueries({ queryKey: qk.backends.list() }),
      qc.invalidateQueries({ queryKey: qk.backends.origins() }),
    ]);
  const failed = (e: unknown, fallback: string) => {
    if (isSessionExpired(e)) onSessionExpired();
    else toast({ title: failureText(e, fallback) });
  };
  const currentDefault = backends.data?.default_backend;
  // One field, one validated write: it applies at once, and a refusal puts the switch back.
  const makeDefault = useInstantSetting(
    currentDefault === name,
    page,
    async () => {
      const confirm = confirmNext.current;
      confirmNext.current = undefined;
      const body = { default_backend: name };
      if (!confirm) {
        const plan = await validateSection('storage', body);
        if (!plan.ok && /route:default/.test(plan.error ?? '')) {
          setAskDefault({ from: currentDefault ?? '' });
          return null;
        }
      }
      const res = await applySection(qc, 'storage', body, null, confirm);
      if (res.ok) await refresh();
      return res;
    },
    'The proxy did not change the default backend',
  );

  if (backends.isLoading) return <LoadingState label="Loading the backend" heading={name} />;
  if (!backends.data) return <LoadFailed level={1} error={backends.error} onRetry={() => void backends.refetch()} />;
  const all = backends.data.backends;
  const b: BackendInfo | undefined = all.find((x) => x.name === name);
  if (!b) {
    return (
      <Placeholder
        level={1}
        icon="warning"
        title={`No Backend Named “${name}”`}
        description="It does not exist, or it was removed"
        action={<Link className="kit-btn kit-btn--pill" href={LIST_HREF}>Show All Backends</Link>}
      />
    );
  }

  const defaultName = backends.data.default_backend;
  const isDefault = defaultName === b.name;
  const here = buckets?.[b.name] ?? [];
  const state = reachability(b.health);
  const health = b.health;
  const atomic = atomicWritesWords(b.capability);
  const isS3 = b.backend_type !== 'filesystem';
  const enc = b.encryption;
  const envDefault = b.name === 'default' ? findEnvOverride(config.data?.env_overrides, 'storage.backends[default].type') : null;
  const removeReason = removeBlockedReason({ isDefault, buckets: here.length, backends: all.length });
  const encryptionCounts = origins.data ? backendBucketCounts(origins.data.buckets)[b.name] : undefined;

  const testConnection = async () => {
    setTesting(true);
    try {
      const entry = await probeBackend(b.name);
      toast({ title: entry.status === 'healthy' ? `${b.name} is reachable` : backendHealthSentence(entry.status, entry.detail) });
      await refresh();
    } catch (e) {
      failed(e, 'The connection test failed');
    } finally {
      setTesting(false);
    }
  };

  /** The Remove dialog's work: null when done, else what went wrong (the dialog stays open with it). */
  const remove = async (): Promise<string | null> => {
    try {
      const res = await deleteBackend(b.name);
      if (!res.success) throw new Error(res.error ?? 'The proxy did not remove the backend');
      setRemoving(false);
      // Back must not land on the page of a removed backend.
      navigate(LIST_HREF, { replace: true });
      toast({ title: `Backend ${b.name} removed` });
      await refresh();
      return null;
    } catch (e) {
      if (!isSessionExpired(e)) return failureText(e, 'The proxy did not remove the backend');
      onSessionExpired();
      return null;
    }
  };

  return (
    <>
      <WriteBanner page={page} />
      <header className="next-pagehead">
        <PathBar crumbs={[{ label: 'Backends', href: LIST_HREF }, { label: b.name, href: settingsHref({ page: 'backend', name: b.name }) }]} />
        <div className="next-viewhead">
          <h1 className="next-title kit-mono" tabIndex={-1}>{b.name}</h1>
          <Button onPress={() => void testConnection()} isDisabled={testing}>
            {testing ? 'Testing…' : 'Test Connection'}
          </Button>
        </div>
        <p className="next-caption">{backendKind(b)}</p>
      </header>

      <BoxedGroup level={2} title="Health">
        <PropertyRow
          label="Status"
          below={health && health.status !== 'healthy' ? backendHealthSentence(health.status, health.detail) : undefined}
          value={<StatusText tone={state.tone}>{state.label}</StatusText>}
        />
        {health && (
          <PropertyRow label="Last Checked" value={<span title={new Date(health.probed_at * 1000).toLocaleString()}>{relativeTime(health.probed_at * 1000)}</span>} />
        )}
        {atomic && (
          <PropertyRow
            label="Atomic Writes"
            below={b.capability?.verdict === 'cas-verified' ? undefined : (b.capability_words ?? undefined)}
            value={<StatusText tone={atomic.tone}>{atomic.label}</StatusText>}
          />
        )}
        {(b.read_only_buckets ?? []).length > 0 && (
          <PropertyRow label="Read-Only Buckets" below={`${nameList(b.read_only_buckets ?? [])}: encrypted, and this backend has no atomic writes`} />
        )}
      </BoxedGroup>

      <BoxedGroup
        level={2}
        title="Connection"
        caption={envDefault ? envOverrideHelp(envDefault).replace('this value', 'this backend') : undefined}
        captionId={editReasonId}
      >
        {isS3 ? (
          <>
            <PropertyRow label="Endpoint" mono={Boolean(b.endpoint)} value={b.endpoint || 'AWS default'} />
            {b.region && <PropertyRow label="Region" mono value={b.region} />}
            <PropertyRow label="Path-Style URLs" value={b.force_path_style === false ? 'Off' : 'On'} />
            {b.access_key_id && (
              <PropertyRow
                label="Access Key ID"
                mono
                value={b.access_key_id}
                action={<IconButton label="Copy Access Key ID" icon="copy" onPress={() => void copy(b.access_key_id ?? '', 'Access key ID copied')} />}
              />
            )}
            <ActionRow
              label="Edit Connection…"
              onPress={() => setEditing(true)}
              isDisabled={Boolean(envDefault)}
              describedBy={envDefault ? editReasonId : undefined}
            />
          </>
        ) : (
          <PropertyRow label="Path" mono below={b.path || 'Not set'} />
        )}
      </BoxedGroup>

      <BoxedGroup
        level={2}
        title="Routing"
        caption={isDefault ? 'To change the default, turn it on for a different backend' : undefined}
      >
        <SwitchRow
          title="Default Backend"
          subtitle="New buckets are created here"
          isSelected={makeDefault.value}
          isDisabled={isDefault}
          isPending={makeDefault.isPending}
          onChange={(on) => {
            if (on) void makeDefault.set(true);
          }}
          status={makeDefault.status}
        />
        <LinkRow
          href={withParams(settingsHref({ page: 'buckets' }), { backend: name })}
          title="Buckets"
          subtitle={buckets === null ? undefined : here.length > 0 ? nameList(here) : 'No bucket is stored here'}
          value={buckets === null || here.length === 0 ? undefined : String(here.length)}
        />
      </BoxedGroup>

      <BoxedGroup level={2} title="Encryption">
        <PropertyRow label="New Writes" below={backendBucketCountText(encryptionCounts) ?? undefined} value={encryptionWords(enc)} />
        {enc.mode === 'aes256-gcm-proxy' && enc.key_id && <PropertyRow label="Key ID" mono value={enc.key_id} />}
        {enc.mode === 'sse-kms' && enc.kms_key_id && <PropertyRow label="KMS Key" mono below={enc.kms_key_id} />}
        <LinkRow {...CLASSIC_BACKENDS} title="Change Encryption" subtitle="On the classic Backends page, with a review of the objects it converts" />
      </BoxedGroup>

      <BoxedGroup level={2} caption={removeReason ?? undefined} captionId={removeReasonId}>
        <ActionRow
          label="Remove Backend…"
          destructive
          onPress={() => setRemoving(true)}
          isDisabled={removeReason !== null}
          describedBy={removeReason ? removeReasonId : undefined}
        />
      </BoxedGroup>

      {editing && (
        <EditConnectionDialog
          backend={b}
          onCancel={() => setEditing(false)}
          onSessionExpired={onSessionExpired}
          onSaved={(answer) => {
            setEditing(false);
            toast({ title: 'Connection saved' });
            page.report(answer);
            void refresh();
          }}
        />
      )}
      <Dialog
        isOpen={removing}
        title={`Remove Backend ${b.name}?`}
        actionLabel="Remove Backend"
        busyLabel="Removing…"
        destructive
        onCancel={() => setRemoving(false)}
        onAction={remove}
      >
        <p>The proxy forgets this backend and its credentials. The data stored there is not deleted</p>
      </Dialog>
      <Dialog
        isOpen={askDefault !== null}
        title={`Make ${b.name} the Default Backend?`}
        actionLabel="Make Default"
        destructive
        onCancel={() => setAskDefault(null)}
        onAction={() => {
          setAskDefault(null);
          confirmNext.current = { routeDefault: true };
          void makeDefault.set(true);
        }}
      >
        <p>
          {`The default backend ${askDefault?.from ?? ''} encrypts. ${b.name} does not, so new writes to buckets without a backend of their own are stored as plaintext`}
        </p>
      </Dialog>
    </>
  );
}
