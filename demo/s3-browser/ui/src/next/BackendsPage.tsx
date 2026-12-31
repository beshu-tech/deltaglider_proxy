import { useId, useState } from 'react';
import { useRowDialog } from './rowDialog';
import { Link } from 'react-aria-components';
import { useQueryClient, type QueryClient } from '@tanstack/react-query';
import {
  backendHealthSentence,
  ConfigConflictError,
  deleteBackend,
  getSectionVersioned,
  probeBackend,
  type BackendInfo,
  type SectionRead,
} from '../adminApi';
import { applySection, dryRunSection, sectionApplyErrorText } from '../applySection';
import { backendKind } from '../backendSummary';
import { backendBucketCountText, backendBucketCounts, bucketsWhoseEncryptionChanged, dominantTransition, type ReencryptTransition } from '../bucketEncryption';
import { buildClearLegacySectionBody } from '../backendEncryptionPayload';
import { needsAtomicWrites, atomicWrites } from '../atomicWrites';
import { backendEncryptionEnvPath, envOverrideHelp, findEnvOverride } from '../envOverrides';
import { isSessionExpired } from '../errorHandling';
import { StorageAskCancelled } from '../confirmBroker';
import { isGone } from '../adminFailure';
import { useSessionExpiredOn } from '../hooks/useSessionExpiredOn';
import { failureToast, failureText } from './errorText';
import { useAdminConfig } from '../queries/config';
import { useBackends, useBucketOrigins } from '../queries/backends';
import { qk } from '../queries/keys';
import { RelativeTime } from '../components/RelativeTime';
import { ActionRow, BoxedGroup, LinkRow, PropertyRow, SwitchRow } from '../kit/BoxedList';
import { Button, IconButton } from '../kit/Button';
import { Dialog } from '../kit/Dialog';
import { PathBar } from '../kit/PathBar';
import { LoadingState, Placeholder } from '../kit/StatePage';
import { StatusText } from '../kit/Status';
import { useToast } from '../kit/toastContext';
import { AddBackendDialog, EditConnectionDialog } from './BackendDialogs';
import { BackendEncryptionDialog, type Applied } from './EncryptionDialogs';
import { CheckAgainButton, ConversionRow, LegacyKeyGroup } from './EncryptionRows';
import { appliedText, keyChangeBlocked, KEY_SLOT_REASON, refusalText } from './encryptionView';
import { applyChange, writeFailure } from './encryptionWrite';
import { ReencryptProposalDialog } from './JobStartDialogs';
import {
  atomicWritesWords,
  backendSubtitle,
  bucketsByBackend,
  encryptionWords,
  nameList,
  reachability,
  removeBlockedReason,
  backendWireEntry,
  CONNECTION_MERGE,
  type BackendEntry,
} from './backendsView';
import { byName, openRow, readRowAgain, saveRow, sectionListTarget, type EditBase, type RowWrite } from './settingWrite';
import { withParams } from '../nextUi';
import { OPAQUE_ETAG_WORDS } from './bucketsView';
import { leafCaption, settingsHref } from './settingsNav';
import { useInstantSetting, usePageWrites } from './useSettingWrite';
import { WriteBanner } from './WriteBanner';
import { useCopy } from './useObjectActions';

interface PageProps {
  navigate: (url: string, opts?: { replace?: boolean }) => void;
  onSessionExpired: () => void;
}

const LIST_HREF = settingsHref({ page: 'backends' });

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
      description={failureText(error, 'The backends did not load')}
      action={<Button variant="pill" onPress={onRetry}>Retry</Button>}
    />
  );
}

/** Settings › Backends: one row for each backend, and Add Backend…. */
export function BackendsList({ navigate, onSessionExpired }: PageProps) {
  const toast = useToast();
  const { backends, origins, buckets } = useBackendData(onSessionExpired);
  const [adding, setAdding] = useState(false);
  const ownEncryption = origins.data ? backendBucketCounts(origins.data.buckets) : {};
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
              subtitle={backendSubtitle(b, buckets ? (buckets[b.name]?.length ?? 0) : null, b.name === defaultName, ownEncryption[b.name]?.override ?? 0)}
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

const CONNECTION_CHANGED = 'The storage configuration changed in another tab or by another admin, so nothing was saved';
/** Edit Connection: one entry of the storage section's `backends`, written with If-Match. */
const CONNECTION_WRITE = (qc: QueryClient): RowWrite<BackendEntry, SectionRead<unknown> | null> => ({
  ...CONNECTION_MERGE,
  target: sectionListTarget<BackendEntry[], { backends?: BackendEntry[] } | null>(qc, 'storage', (body) => body?.backends ?? [], (backends) => ({ backends })),
  noun: 'backend',
  changed: CONNECTION_CHANGED,
  write: (cur, base, merged) => base.withRow(cur, backendWireEntry(merged)),
});

/** Settings › Backends › one backend: Health, Connection, Routing, Encryption, Remove. */
export function BackendDetail({ name, navigate, onSessionExpired }: PageProps & { name: string }) {
  const toast = useToast();
  const copy = useCopy();
  const qc = useQueryClient();
  const { backends, origins, buckets } = useBackendData(onSessionExpired);
  const config = useAdminConfig({ onSessionExpired });
  const [testing, setTesting] = useState(false);
  const editDialog = useRowDialog<{ edit: EditBase<BackendEntry, SectionRead<unknown> | null> }>();
  const editing = editDialog.state;
  const [removing, setRemoving] = useState(false);
  const [encrypting, setEncrypting] = useState<'change' | 'rotate' | null>(null);
  const [proposal, setProposal] = useState<{ buckets: string[]; transition: ReencryptTransition } | null>(null);
  const editReasonId = useId();
  const removeReasonId = useId();
  const encReasonId = useId();
  // A deleted backend: its page goes back to the list.
  const page = usePageWrites(onSessionExpired, () => {
    void Promise.all([qc.invalidateQueries({ queryKey: qk.backends.list() }), qc.invalidateQueries({ queryKey: qk.backends.origins() })]);
    navigate(LIST_HREF, { replace: true });
  });

  const refresh = () =>
    Promise.all([
      qc.invalidateQueries({ queryKey: qk.backends.list() }),
      qc.invalidateQueries({ queryKey: qk.backends.origins() }),
    ]);
  const failed = (e: unknown, fallback: string) => {
    if (isSessionExpired(e)) onSessionExpired();
    else toast(failureToast(failureText(e, fallback)));
  };
  // Edit Connection opens on a read of the storage section: the save merges onto it and sends its version.
  const openConnection = async () => {
    try {
      const edit = openRow(await CONNECTION_WRITE(qc).target.load(), byName<BackendEntry>(name), {});
      if (edit && edit.origin.row.type === 's3') editDialog.open({ edit });
      else toast({ title: `The backend ${name} is not an S3 backend in the storage configuration. Reload the page` });
    } catch (e) {
      failed(e, 'The storage configuration did not load');
    }
  };
  const currentDefault = backends.data?.default_backend;
  // One field, one validated write: it applies at once, and a refusal puts the switch back.
  const makeDefault = useInstantSetting(
    currentDefault === name,
    page,
    async () => {
      const body = { default_backend: name };
      const read = await getSectionVersioned('storage');
      // Storage rows and downgrades (new writes stored as plaintext) are asked in the confirm host.
      const dry = await dryRunSection('storage', body, read);
      // The ask was closed: nothing is written.
      if (dry.cancelled) return null;
      const confirm = dry.confirm;
      try {
        const res = await applySection(qc, 'storage', body, read, confirm);
        if (res.ok) await refresh();
        return res;
      } catch (e) {
        if (e instanceof ConfigConflictError) {
          void refresh();
          throw new Error(sectionApplyErrorText(e, ''), { cause: e });
        }
        throw e;
      }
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
  // An env variable that sets the key or the KMS id makes the encryption read-only here.
  const encEnv =
    findEnvOverride(config.data?.env_overrides, backendEncryptionEnvPath(b.name, 'key')) ??
    findEnvOverride(config.data?.env_overrides, backendEncryptionEnvPath(b.name, 'kms_key_id'));
  // The conversions of the buckets that follow this backend's encryption: one row each.
  const conversions = (origins.data?.buckets ?? []).flatMap((o) => {
    const e = o.effective_encryption;
    return e && e.source !== 'bucket' && e.backend === b.name && e.conversion?.run ? [{ bucket: o.name, view: e.conversion }] : [];
  });
  const slotBlocked = keyChangeBlocked(enc);
  const rotateReason = slotBlocked ? KEY_SLOT_REASON : needsAtomicWrites(b.name, atomicWrites(b.capability));
  // Why a change is off: the key slot blocks every change, a missing atomic write blocks only a new key.
  const encReason = encEnv ? envOverrideHelp(encEnv).replace('this value', "this backend's encryption key") : slotBlocked ? KEY_SLOT_REASON : enc.mode === 'aes256-gcm-proxy' ? rotateReason : null;

  /** After the write: the toast, the page banner, fresh lists, then the offer of a re-encrypt for the buckets whose setting changed. */
  const encryptionApplied = async (a: Applied) => {
    const before = origins.data?.buckets ?? [];
    setEncrypting(null);
    page.report(a.answer);
    toast({ title: appliedText(b.name, a.started, a.withoutJob) });
    await refresh();
    const after = (await origins.refetch()).data?.buckets ?? [];
    // A bucket whose conversion the apply started has its job already.
    const converting = new Set([...a.started, ...a.withoutJob].map((c) => c.bucket));
    const changed = bucketsWhoseEncryptionChanged(before, after).filter((c) => !converting.has(c.bucket));
    if (changed.length > 0) setProposal({ transition: dominantTransition(changed), buckets: changed.map((c) => c.bucket) });
  };

  /** Clear Legacy Key: null when done, else the sentence that says why not. */
  const clearLegacy = async (): Promise<string | null> => {
    const legacyId = enc.legacy_key_id;
    if (!legacyId) return 'The proxy shows no legacy key on this backend. Reload the page';
    try {
      const res = await applyChange(qc, (storage) => buildClearLegacySectionBody(b.name, storage), { keyRemovals: [legacyId] });
      if (!res.ok) return refusalText(res.error);
      page.report(res);
      qc.removeQueries({ queryKey: qk.backends.legacyKeyUsage(b.name) });
      toast({ title: `Legacy key cleared on backend ${b.name}` });
      await refresh();
      return null;
    } catch (e) {
      if (!isSessionExpired(e)) return writeFailure(e, 'The proxy did not clear the legacy key');
      onSessionExpired();
      return null;
    }
  };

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
      // The tick dialog was closed: the removal is cancelled, with no error.
      if (e instanceof StorageAskCancelled) {
        setRemoving(false);
        return null;
      }
      // Removed elsewhere: the sentence, the page closes, the row goes.
      if (isGone(e)) {
        setRemoving(false);
        navigate(LIST_HREF, { replace: true });
        toast(failureToast(failureText(e, 'The proxy did not remove the backend')));
        await refresh();
        return null;
      }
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
          <Button onPress={() => void testConnection()} isPending={testing}>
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
          <PropertyRow label="Last Checked" value={<RelativeTime at={health.probed_at * 1000} />} />
        )}
        {atomic && (
          <PropertyRow
            label="Atomic Writes"
            below={b.capability?.verdict === 'cas-verified' ? undefined : (b.capability_words ?? undefined)}
            value={<StatusText tone={atomic.tone}>{atomic.label}</StatusText>}
            action={b.capability?.verdict === 'cas-verified' ? undefined : <CheckAgainButton backend={b.name} onSessionExpired={onSessionExpired} />}
          />
        )}
        {(b.read_only_buckets ?? []).length > 0 && (
          <PropertyRow
            label="Read-Only Buckets"
            below={`${nameList(b.read_only_buckets ?? [])}: encrypted, and this backend has no atomic writes. Reads work and writes are refused. Move them to a backend with atomic writes with a migrate job`}
            action={<CheckAgainButton backend={b.name} onSessionExpired={onSessionExpired} />}
          />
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
              onPress={() => void openConnection()}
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

      <BoxedGroup level={2} title="Encryption" captionId={encReasonId} caption={encReason ?? undefined}>
        <PropertyRow label="New Writes" below={backendBucketCountText(encryptionCounts) ?? undefined} value={encryptionWords(enc)} />
        {enc.mode === 'aes256-gcm-proxy' && enc.key_id && <PropertyRow label="Key ID" mono value={enc.key_id} />}
        {enc.mode === 'aes256-gcm-proxy' && enc.opaque_etag && <PropertyRow label="ETags" value={OPAQUE_ETAG_WORDS} />}
        {enc.mode === 'sse-kms' && enc.kms_key_id && <PropertyRow label="KMS Key" mono below={enc.kms_key_id} />}
        {!encEnv && <ActionRow label="Change Encryption…" onPress={() => setEncrypting('change')} isDisabled={slotBlocked} describedBy={slotBlocked ? encReasonId : undefined} />}
        {!encEnv && enc.mode === 'aes256-gcm-proxy' && (
          <ActionRow label="Rotate Key…" onPress={() => setEncrypting('rotate')} isDisabled={rotateReason !== null} describedBy={rotateReason ? encReasonId : undefined} />
        )}
      </BoxedGroup>

      {conversions.length > 0 && (
        <BoxedGroup
          level={2}
          title="Conversions"
          caption={enc.shim_active ? 'A re-encrypt job moves the objects of these buckets from the old key to the current key' : 'Until the deadline, clients read the unencrypted objects of these buckets while a re-encrypt job encrypts them'}
        >
          {conversions.map((c) => (
            <ConversionRow key={c.bucket} bucket={c.bucket} view={c.view} backend={b.name} capability={b.capability} legacyKey={enc.shim_active} onSessionExpired={onSessionExpired} />
          ))}
        </BoxedGroup>
      )}

      {enc.shim_active && <LegacyKeyGroup owner={`backend ${b.name}`} backend={b.name} legacyKeyId={enc.legacy_key_id ?? ''} readOnly={Boolean(encEnv)} clear={clearLegacy} />}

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
          edit={editing.edit}
          onCancel={editDialog.close}
          onSessionExpired={onSessionExpired}
          save={async (draft, ticks) => {
            const claim = editDialog.claim();
            const answer = await saveRow(CONNECTION_WRITE(qc), editing.edit, draft, ticks, (edit) => claim.set({ edit }));
            await qc.invalidateQueries({ queryKey: qk.backends.list() });
            claim.close();
            toast({ title: 'Connection saved' });
            if (answer) page.report(answer);
            void refresh();
          }}
          reread={(draft) => {
            const claim = editDialog.claim();
            return readRowAgain(CONNECTION_WRITE(qc), editing.edit, draft, (edit) => claim.set({ edit }));
          }}
        />
      )}
      {encrypting && (
        <BackendEncryptionDialog backend={b} intent={encrypting} onClose={() => setEncrypting(null)} onApplied={(a) => void encryptionApplied(a)} onSessionExpired={onSessionExpired} />
      )}
      {proposal && (
        <ReencryptProposalDialog buckets={proposal.buckets} transition={proposal.transition} backendName={b.name} onClose={() => setProposal(null)} onSessionExpired={onSessionExpired} />
      )}
      <Dialog
        isOpen={removing}
        title={`Remove Backend ${b.name}?`}
        actionLabel="Remove Backend"
        busyLabel="Removing…"
        destructive
        target={{ kind: 'Backend', name: b.name }}
        onCancel={() => setRemoving(false)}
        onAction={remove}
      >
        <p>The proxy forgets this backend and its credentials. The data stored there is not deleted</p>
      </Dialog>
    </>
  );
}
