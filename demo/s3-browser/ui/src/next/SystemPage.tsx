import { useEffect, useId, useRef, useState, type ReactNode } from 'react';
import { useQuery, useQueryClient } from '@tanstack/react-query';
import { exportBackup, getSectionVersioned, isAdminStatus, type ImportBackupMode, type ImportBackupResult } from '../adminApi';
import { derivedLimitRows } from '../derivedLimits';
import { describeIntent, publishPlan, storageLabel, WITNESS_TEXT, type WitnessMismatch } from '../encryptionWitness';
import { findEnvOverride, type EnvOverride } from '../envOverrides';
import { isSessionExpired } from '../errorHandling';
import { useSessionExpiredOn } from '../hooks/useSessionExpiredOn';
import { ActionRow, BoxedGroup, PropertyRow } from '../kit/BoxedList';
import { Button } from '../kit/Button';
import { Dialog } from '../kit/Dialog';
import { LoadingState, Placeholder } from '../kit/StatePage';
import { StatusText } from '../kit/Status';
import { useToast } from '../kit/toastContext';
import { NO_VALUE } from '../kit/logic';
import { useAdminConfig, useIamMode } from '../queries/config';
import { useEncryptionWitness, usePublishEncryptionWitness } from '../queries/encryptionWitness';
import { useSyncStatus } from '../queries/syncStatus';
import { qk } from '../queries/keys';
import { downBackendsSentences } from '../backendHealth';
import { useDownBackends } from '../queries/backends';
import { useStorageStatus } from '../queries/storageStatus';
import { DECLARATIVE_IMPORT_BLOCKED } from '../iamImportSummary';
import { CachesDialog, LargestFileDialog, ListenDialog, LogLevelDialog, SyncBucketDialog, TlsDialog } from './SystemDialogs';
import { ExportYamlDialog, ImportIamDialog, ImportSettingsDialog, RestoreBackupDialog, RestoredDialog, SectionYamlDialog } from './SystemYamlDialogs';
import { failureToast, failureSentence } from './errorText';
import { leafCaption, titleCase } from './settingsNav';
import { type WriteAnswer } from './settingWrite';
import {
  BACKUP_NOTE,
  CACHE_FIELDS,
  cacheValue,
  envNote,
  largestFileFacts,
  LISTEN_DEFAULT,
  limitBelow,
  limitText,
  logLevelWords,
  PATH,
  REQUEST_LIMITS,
  requestLimitBelow,
  RESTART_NOTE,
  RESTORE_WARNING,
  storageFacts,
  syncState,
  tlsForm,
  tlsSummary,
  WITNESS_ID,
  WITNESS_TONE,
  type AdvancedBody,
  type CacheField,
} from './systemView';
import { mayRetry } from './retryOffer';
import { usePageWrites } from './useSettingWrite';
import { WriteBanner } from './WriteBanner';
import { downloadBlob } from '../utils';

type Open = 'size' | 'listen' | 'tls' | 'caches' | 'log' | 'sync' | 'section' | 'exportSettings' | 'importSettings' | 'exportIam' | 'importIam' | null;

/** The advanced section with its version: the System dialogs write it, and the cache key sits under the config. */
const ADVANCED_KEY = [...qk.config(), 'section', 'advanced'] as const;

/** A group's caption that names the environment variable that sets a field. */
function EnvCaption({ id, notes }: { id: string; notes: Array<string | undefined> }) {
  const shown = notes.filter((n): n is string => Boolean(n));
  return shown.length === 0 ? null : <span id={id}>{shown.join('. ')}</span>;
}

/** Settings › System: storage and its limits, the listener, caches, logging, sync, the witness, YAML and backup; every change is a dialog. */
export function SystemView({ onSessionExpired }: { onSessionExpired: () => void }) {
  const toast = useToast();
  const qc = useQueryClient();
  const page = usePageWrites(onSessionExpired);
  const config = useAdminConfig({ onSessionExpired });
  const advanced = useQuery({ queryKey: ADVANCED_KEY, queryFn: () => getSectionVersioned<AdvancedBody | null>('advanced'), retry: false });
  const status = useStorageStatus();
  const down = useDownBackends();
  const witness = useEncryptionWitness();
  const syncHealth = useSyncStatus(Boolean(config.data?.config_sync_bucket));
  const publish = usePublishEncryptionWitness();
  const { readOnly: iamWritesOff } = useIamMode(onSessionExpired);
  const [open, setOpen] = useState<Open>(null);
  const [restoring, setRestoring] = useState<File | null>(null);
  const [restored, setRestored] = useState<{ result: ImportBackupResult; mode: ImportBackupMode } | null>(null);
  const [downgrade, setDowngrade] = useState<WitnessMismatch[] | null>(null);
  const picker = useRef<HTMLInputElement>(null);
  const downloading = useRef(false);
  const witnessRef = useRef<HTMLDivElement>(null);
  const sizeNote = useId();
  const listenNote = useId();
  const tlsNote = useId();
  const cacheNote = useId();
  const logNote = useId();
  const syncNote = useId();
  const importNote = useId();
  useSessionExpiredOn(advanced.error, onSessionExpired);
  useSessionExpiredOn(witness.error, onSessionExpired);
  useSessionExpiredOn(syncHealth.error, onSessionExpired);
  const close = () => setOpen(null);

  // The warning of a bucket links here with ?focus=encryption-witness.
  const witnessShown = witness.data != null;
  useEffect(() => {
    if (!witnessShown || new URLSearchParams(window.location.search).get('focus') !== WITNESS_ID) return;
    witnessRef.current?.scrollIntoView({ block: 'start' });
  }, [witnessShown]);

  const heading = (
    <header className="next-pagehead">
      <div className="next-viewhead">
        <h1 className="next-title" tabIndex={-1}>System</h1>
      </div>
      <p className="next-caption">{leafCaption('system')}</p>
    </header>
  );
  if (advanced.isLoading || config.isLoading) return <LoadingState label="Loading the system settings" heading="System" />;
  const cfg = config.data;
  const body = advanced.data?.body ?? null;
  if (!advanced.data || !cfg) {
    return (
      <Placeholder
        level={1}
        icon="warning"
        title="System Settings Cannot Be Loaded"
        description={failureSentence(advanced.error ?? config.error, 'The system settings did not load')}
        action={<Button variant="pill" onPress={() => void Promise.all([advanced.refetch(), config.refetch()])}>Retry</Button>}
      />
    );
  }

  const env = (path: string): EnvOverride | null => findEnvOverride(cfg.env_overrides, path);
  const sizeEnv = env(PATH.maxObjectSize);
  const listenEnv = env(PATH.listen);
  const tlsEnv = env(PATH.tls) ?? env('advanced.tls.cert_path') ?? env('advanced.tls.key_path');
  const logEnv = env(PATH.logLevel);
  const syncEnv = env(PATH.syncBucket);
  const lockedCaches: Partial<Record<CacheField, string>> = {};
  for (const c of CACHE_FIELDS) {
    const e = env(c.path);
    if (e) lockedCaches[c.id] = `${c.label}: ${envNote(e)}`;
  }
  const allCachesLocked = Object.keys(lockedCaches).length === CACHE_FIELDS.length;

  const done = (title: string) => (answer: WriteAnswer) => {
    close();
    page.report(answer);
    toast({ title });
    void qc.invalidateQueries({ queryKey: qk.config() });
    // The Storage group names the largest file: read it again now, not at the next poll.
    void qc.invalidateQueries({ queryKey: qk.storageStatus() });
  };

  const admin = status.data && isAdminStatus(status.data) ? status.data : null;
  const storage = admin ? storageFacts(admin) : null;
  const largest = largestFileFacts(cfg.limits, admin?.largest_file ?? cfg.max_object_size);
  const limits = cfg.limits ?? null;
  const limitRows = limits ? derivedLimitRows(limits) : [];
  const tls = tlsSummary(body?.tls);
  const sync = syncState(body?.config_sync_bucket, cfg.config_sync_bucket, syncHealth.data);

  const download = async () => {
    if (downloading.current) return;
    downloading.current = true;
    try {
      const { blob, filename } = await exportBackup();
      downloadBlob(blob, filename, () => toast({ title: 'Backup downloaded' }));
    } catch (e) {
      if (isSessionExpired(e)) onSessionExpired();
      else toast(failureToast(failureSentence(e, 'The proxy did not make the backup'), mayRetry(e) ? { label: 'Retry', onAction: () => void download() } : undefined));
    } finally {
      downloading.current = false;
    }
  };

  const runPublish = async (list: WitnessMismatch[]) => {
    try {
      const res = await publish.mutateAsync(publishPlan(list, cfg));
      toast({ title: `Published this instance's setting. The witness now reports: ${res.status}` });
    } catch (e) {
      if (isSessionExpired(e)) onSessionExpired();
      else toast(failureToast(failureSentence(e, 'The proxy did not publish the setting'), mayRetry(e) ? { label: 'Retry', onAction: () => void runPublish(list) } : undefined));
    }
  };
  const askPublish = (list: WitnessMismatch[]) => {
    if (publishPlan(list, cfg).downgrades.length > 0) setDowngrade(list);
    else void runPublish(list);
  };
  const w = witness.data ?? null;
  const mismatches = w?.mismatches ?? [];

  return (
    <>
      <WriteBanner page={page} />
      {heading}

      <BoxedGroup level={2} title="Storage" captionId={sizeNote} caption={sizeEnv ? envNote(sizeEnv) : undefined}>
        {storage ? (
          <PropertyRow
            label="Status"
            value={<StatusText tone={storage.tone}>{storage.title}</StatusText>}
            below={
              <span className="next-lines">
                {storage.lines.map((l) => <span key={l}>{l}</span>)}
                {storage.hint && <span className="next-quiet">{storage.hint}</span>}
              </span>
            }
          />
        ) : (
          <PropertyRow label="Status" value={status.isError ? NO_VALUE : 'Checking the disk'} below={status.isError ? 'The proxy did not answer. The next check is in a few seconds' : undefined} />
        )}
        {down.length > 0 && (
          <PropertyRow label="Backends" value={<StatusText tone="bad">{down.length === 1 ? 'One does not answer' : `${down.length} do not answer`}</StatusText>} below={downBackendsSentences(down)} />
        )}
        <PropertyRow label="Largest File" value={largest.value} below={largest.source || undefined} />
        <ActionRow label="Change Largest File…" onPress={() => setOpen('size')} isDisabled={sizeEnv !== null} describedBy={sizeEnv ? sizeNote : undefined} />
      </BoxedGroup>

      {limits && (
        <BoxedGroup
          level={2}
          title="Space Limits"
          caption="The proxy derives these values at start from the free space of its spool directory. Each row says who decided it. An environment variable sets a value by hand; a change needs a restart"
        >
          <PropertyRow label="Spool Directory" mono value={limits.spool_dir ?? NO_VALUE} />
          {limits.free_bytes !== undefined && <PropertyRow label="Free Space" value={limitFree(limits.free_bytes)} />}
          {limitRows.map((r) => (
            <PropertyRow key={r.id} label={titleCase(r.label)} value={r.value} below={limitBelow(r.source, r.help, r.envVar)} />
          ))}
          {(limits.warnings ?? []).map((m) => (
            <PropertyRow key={m} label="Warning" below={<StatusText tone="warn">{m}</StatusText>} />
          ))}
        </BoxedGroup>
      )}

      <BoxedGroup level={2} title="Listener and TLS" caption={RESTART_NOTE}>
        <PropertyRow label="Listen Address" mono value={body?.listen_addr ?? LISTEN_DEFAULT} below={body?.listen_addr ? undefined : 'The default'} />
        <EnvCaption id={listenNote} notes={[envNote(listenEnv)]} />
        <ActionRow label="Change Listen Address…" onPress={() => setOpen('listen')} isDisabled={listenEnv !== null} describedBy={listenEnv ? listenNote : undefined} />
        <PropertyRow label="TLS" value={tls.value} below={tls.below} />
        <EnvCaption id={tlsNote} notes={[envNote(tlsEnv)]} />
        <ActionRow label="Change TLS…" onPress={() => setOpen('tls')} isDisabled={tlsEnv !== null} describedBy={tlsEnv ? tlsNote : undefined} />
      </BoxedGroup>

      <BoxedGroup level={2} title="Caches and Threads" captionId={cacheNote} caption={Object.values(lockedCaches).join('. ') || undefined}>
        {CACHE_FIELDS.map((c) => (
          <PropertyRow key={c.id} label={c.label} value={cacheValue(c, body)} below={c.restart ? `${c.help}. Needs a restart` : c.help} />
        ))}
        <ActionRow label="Change Caches…" onPress={() => setOpen('caches')} isDisabled={allCachesLocked} describedBy={allCachesLocked ? cacheNote : undefined} />
      </BoxedGroup>

      <BoxedGroup level={2} title="Request Limits" caption="Set by environment variables. A change needs a restart">
        {REQUEST_LIMITS.map((l) => (
          <PropertyRow key={l.id} label={l.label} value={`${cfg[l.id].toLocaleString('en-US')}${l.unit ? ` ${l.unit}` : ''}`} below={requestLimitBelow(l.help, l.env)} />
        ))}
      </BoxedGroup>

      <BoxedGroup level={2} title="Logging" captionId={logNote} caption={logEnv ? envNote(logEnv) : 'A change takes effect with no restart'}>
        <PropertyRow label="Log Level" value={logLevelWords(body?.log_level)} />
        <ActionRow label="Change Log Level…" onPress={() => setOpen('log')} isDisabled={logEnv !== null} describedBy={logEnv ? logNote : undefined} />
      </BoxedGroup>

      <BoxedGroup
        level={2}
        title="Config Database Sync"
        captionId={syncNote}
        caption={syncEnv ? envNote(syncEnv) : 'For more than one proxy instance. A shared bucket holds the user database, so every instance has the same users, groups, providers and mapping rules'}
      >
        <PropertyRow label="Sync" value={<StatusText tone={sync.tone}>{sync.value}</StatusText>} below={sync.below} />
        <ActionRow label="Change Sync Bucket…" onPress={() => setOpen('sync')} isDisabled={syncEnv !== null} describedBy={syncEnv ? syncNote : undefined} />
      </BoxedGroup>

      {w && (
        <div id={WITNESS_ID} ref={witnessRef}>
          <BoxedGroup level={2} title="Encryption Witness" caption="For more than one proxy instance. Each instance compares how it encrypts new writes with the setting that the cluster published in the sync bucket">
            <PropertyRow label="Verdict" value={<StatusText tone={WITNESS_TONE[w.status]}>{WITNESS_TEXT[w.status].tag}</StatusText>} below={WITNESS_TEXT[w.status].body} />
            {w.error && <PropertyRow label="Last Sync Error" below={w.error} />}
            {mismatches.map((m) => (
              <PropertyRow
                key={`${m.backend}/${m.bucket}`}
                label={storageLabel(m)}
                below={
                  <span className="next-lines">
                    <span>{`On backend ${m.backend}`}</span>
                    <span>{`This instance: ${describeIntent(m.local)}`}</span>
                    <span>{`Published: ${m.published ? describeIntent(m.published) : 'nothing'}${m.set_by ? ` (set by ${m.set_by})` : ''}`}</span>
                  </span>
                }
                action={<WitnessPublish onPress={() => askPublish([m])} label={`Publish This Instance's Setting for ${storageLabel(m)} on ${m.backend}`} pending={publish.isPending} />}
              />
            ))}
            {mismatches.length > 1 && <ActionRow label="Publish All…" onPress={() => askPublish(mismatches)} />}
          </BoxedGroup>
        </div>
      )}

      <BoxedGroup level={2} title="Configuration as YAML" captionId={importNote} caption={iamWritesOff ? DECLARATIVE_IMPORT_BLOCKED : 'Copy one section, or export and import the settings or the full IAM as YAML. The settings do not include users, groups or providers'}>
        <ActionRow label="Show Section YAML…" onPress={() => setOpen('section')} />
        <ActionRow label="Export Settings YAML…" onPress={() => setOpen('exportSettings')} />
        <ActionRow label="Import Settings YAML…" onPress={() => setOpen('importSettings')} />
        <ActionRow label="Export Full IAM…" onPress={() => setOpen('exportIam')} />
        <ActionRow label="Import Full IAM…" onPress={() => setOpen('importIam')} isDisabled={iamWritesOff} describedBy={iamWritesOff ? importNote : undefined} />
      </BoxedGroup>

      <BoxedGroup level={2} title="Backup" caption={`${BACKUP_NOTE}. ${RESTORE_WARNING}`}>
        <ActionRow label="Download Backup" icon="download" onPress={() => void download()} />
        <ActionRow label="Restore Backup…" icon="upload" onPress={() => picker.current?.click()} />
      </BoxedGroup>
      <input
        ref={picker}
        type="file"
        accept=".zip,.json,application/zip,application/json"
        hidden
        data-focus-ring="parent"
        aria-label="Backup file"
        onChange={(e) => {
          const file = e.target.files?.[0] ?? null;
          e.target.value = '';
          if (file) setRestoring(file);
        }}
      />

      {open === 'size' && (
        <LargestFileDialog initial={limitText(body?.max_object_size)} autoBytes={limits?.max_object_size?.source === 'auto' ? limits.max_object_size.bytes : undefined} onClose={close} onSessionExpired={onSessionExpired} onDone={done('Largest file saved')} />
      )}
      {open === 'listen' && <ListenDialog initial={body?.listen_addr ?? ''} onClose={close} onSessionExpired={onSessionExpired} onDone={done('Listen address saved')} />}
      {open === 'tls' && <TlsDialog initial={tlsForm(body?.tls)} onClose={close} onSessionExpired={onSessionExpired} onDone={done('TLS settings saved')} />}
      {open === 'caches' && <CachesDialog body={body} locked={lockedCaches} onClose={close} onSessionExpired={onSessionExpired} onDone={done('Cache settings saved')} />}
      {open === 'log' && <LogLevelDialog stored={body?.log_level} onClose={close} onSessionExpired={onSessionExpired} onDone={done('Log level saved')} />}
      {open === 'sync' && <SyncBucketDialog initial={body?.config_sync_bucket ?? ''} onClose={close} onSessionExpired={onSessionExpired} onDone={done('Sync bucket saved')} />}
      {open === 'section' && <SectionYamlDialog onClose={close} onSessionExpired={onSessionExpired} />}
      {open === 'exportSettings' && <ExportYamlDialog kind="settings" onClose={close} onSessionExpired={onSessionExpired} />}
      {open === 'exportIam' && <ExportYamlDialog kind="iam" onClose={close} onSessionExpired={onSessionExpired} />}
      {open === 'importSettings' && (
        <ImportSettingsDialog
          onClose={close}
          onSessionExpired={onSessionExpired}
          onDone={(answer) => {
            close();
            page.report(answer);
            toast({ title: 'Configuration applied' });
          }}
        />
      )}
      {open === 'importIam' && (
        <ImportIamDialog
          onClose={close}
          onSessionExpired={onSessionExpired}
          onDone={() => {
            close();
            toast({ title: 'IAM changes applied' });
          }}
        />
      )}
      {restoring && (
        <RestoreBackupDialog
          file={restoring}
          onClose={() => setRestoring(null)}
          onSessionExpired={onSessionExpired}
          onDone={(result, mode) => {
            setRestoring(null);
            setRestored({ result, mode });
          }}
        />
      )}
      {restored && <RestoredDialog result={restored.result} mode={restored.mode} onClose={() => setRestored(null)} />}
      <Dialog
        isOpen={downgrade !== null}
        title="Publish Plaintext for the Cluster?"
        actionLabel="Publish Plaintext"
        busyLabel="Publishing…"
        destructive
        target={{ kind: 'Storage', name: (downgrade ? publishPlan(downgrade, cfg).downgrades : []).join(', ') }}
        onCancel={() => setDowngrade(null)}
        onAction={async () => {
          const list = downgrade ?? [];
          setDowngrade(null);
          await runPublish(list);
        }}
      >
        <p>{`This instance stores ${(downgrade ? publishPlan(downgrade, cfg).downgrades : []).join(', ')} in plaintext. If you publish that, the other instances must write in plaintext too: an instance that still encrypts refuses writes there until its setting agrees.`}</p>
        <p>New writes are then not encrypted. Objects that are stored now keep their encryption.</p>
      </Dialog>
    </>
  );
}

/** The free space of the spool disk in words. */
function limitFree(bytes: number): ReactNode {
  return `${(bytes / 1024 ** 3).toFixed(1)} GiB`;
}

/** One publish button of a mismatch row: the row names the storage, the button's name says it all. */
function WitnessPublish({ label, pending, onPress }: { label: string; pending: boolean; onPress: () => void }) {
  return (
    <Button onPress={onPress} isPending={pending} aria-label={label}>
      Publish…
    </Button>
  );
}

